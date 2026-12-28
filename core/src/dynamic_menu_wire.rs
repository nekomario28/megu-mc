// SPDX-License-Identifier: LGPL-3.0-or-later
#![forbid(unsafe_code)]
//! Canonical `DMO1` (`megu:mod_menu_open_v1`) wire codec shared by server
//! (`src/main.rs`) and client UI (`client-ui/src/gui_bridge.rs`).
//!
//! Keeping the constants, kind tags, validation rules, encoder, and decoder in
//! one `megu-core` module makes server/client wire drift structurally
//! impossible while staying zero-dependency pure `std`.

use std::fmt;

/// Plugin channel carrying `DMO1` dynamic menu open frames.
pub const MOD_MENU_OPEN_CHANNEL: &str = "megu:mod_menu_open_v1";
/// Wire magic: `"DMO1"`.
pub const DMO1_MAGIC: [u8; 4] = *b"DMO1";
/// Only accepted wire version.
pub const DMO1_VERSION: u8 = 1;
/// Maximum byte length of any length-prefixed string field (`MAX_BRIDGE_STRING`).
pub const MAX_DMO1_STRING_BYTES: usize = 512;
/// Maximum menu slots one open frame may declare.
pub const MAX_DYNAMIC_MENU_SLOTS: usize = 256;
/// Maximum `DataSlot` bars one open frame may declare.
pub const MAX_DYNAMIC_MENU_BARS: usize = 64;
/// Largest panel side, in GUI units.
pub const MAX_DYNAMIC_MENU_PANEL: u16 = 1024;
/// Largest bar side, in GUI units.
pub const MAX_DYNAMIC_MENU_BAR_SIDE: u16 = 1024;
/// Largest magnitude of a slot/bar origin, in GUI units.
pub const MAX_DYNAMIC_MENU_COORD: i16 = 2048;

/// Semantic role of one menu slot on the wire (append-only tags `0x00..=0x06`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dmo1SlotKind {
    Normal,
    Input,
    Fuel,
    Output,
    Armor,
    Offhand,
    Locked,
}

impl Dmo1SlotKind {
    /// Stable wire tag.
    pub const fn wire_tag(self) -> u8 {
        match self {
            Self::Normal => 0x00,
            Self::Input => 0x01,
            Self::Fuel => 0x02,
            Self::Output => 0x03,
            Self::Armor => 0x04,
            Self::Offhand => 0x05,
            Self::Locked => 0x06,
        }
    }

    /// Decodes a wire tag into a slot kind.
    pub const fn from_wire_tag(tag: u8) -> Result<Self, Dmo1Error> {
        match tag {
            0x00 => Ok(Self::Normal),
            0x01 => Ok(Self::Input),
            0x02 => Ok(Self::Fuel),
            0x03 => Ok(Self::Output),
            0x04 => Ok(Self::Armor),
            0x05 => Ok(Self::Offhand),
            0x06 => Ok(Self::Locked),
            other => Err(Dmo1Error::UnknownSlotKind(other)),
        }
    }
}

/// Shape of one `DataSlot`-bound bar on the wire (append-only tags `0x00..=0x07`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dmo1BarKind {
    Flame,
    Arrow,
    Bubbles,
    Fuel,
    Levels,
    Costs,
    Energy,
    Fluid,
}

impl Dmo1BarKind {
    /// Stable wire tag.
    pub const fn wire_tag(self) -> u8 {
        match self {
            Self::Flame => 0x00,
            Self::Arrow => 0x01,
            Self::Bubbles => 0x02,
            Self::Fuel => 0x03,
            Self::Levels => 0x04,
            Self::Costs => 0x05,
            Self::Energy => 0x06,
            Self::Fluid => 0x07,
        }
    }

    /// Decodes a wire tag into a bar kind.
    pub const fn from_wire_tag(tag: u8) -> Result<Self, Dmo1Error> {
        match tag {
            0x00 => Ok(Self::Flame),
            0x01 => Ok(Self::Arrow),
            0x02 => Ok(Self::Bubbles),
            0x03 => Ok(Self::Fuel),
            0x04 => Ok(Self::Levels),
            0x05 => Ok(Self::Costs),
            0x06 => Ok(Self::Energy),
            0x07 => Ok(Self::Fluid),
            other => Err(Dmo1Error::UnknownBarKind(other)),
        }
    }
}

/// One slot in a `DMO1` frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dmo1Slot {
    pub index: u16,
    pub x: i16,
    pub y: i16,
    pub kind: Dmo1SlotKind,
}

/// One `DataSlot`-bound bar in a `DMO1` frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dmo1Bar {
    pub property: u16,
    pub max_property: u16,
    pub kind: Dmo1BarKind,
    pub x: i16,
    pub y: i16,
    pub w: u16,
    pub h: u16,
}

/// Canonical `DMO1` menu-open frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dmo1Frame {
    pub menu_id: String,
    pub window_id: u8,
    pub title: String,
    pub panel_w: u16,
    pub panel_h: u16,
    pub texture: Option<String>,
    pub slots: Vec<Dmo1Slot>,
    pub bars: Vec<Dmo1Bar>,
}

/// Every structural or wire error the `DMO1` codec can reject.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dmo1Error {
    BadMagic,
    UnsupportedVersion(u8),
    ReservedFlags(u8),
    InvalidTextureFlag(u8),
    Truncated,
    InvalidUtf8,
    InvalidMenuId(String),
    StringTooLong(&'static str, usize),
    TooManySlots(usize),
    TooManyBars(usize),
    UnknownSlotKind(u8),
    UnknownBarKind(u8),
    SlotIndexOrder { position: usize, index: u16 },
    InvalidPanelSize { w: u16, h: u16 },
    InvalidBarSide { w: u16, h: u16 },
    CoordinateOutOfRange(i16),
    PropertyIndexOutOfRange(u16),
    TrailingBytes(usize),
}

impl fmt::Display for Dmo1Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadMagic => write!(f, "bad magic (expected DMO1)"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported DMO1 version {v}"),
            Self::ReservedFlags(v) => write!(f, "reserved DMO1 flags 0x{v:02x}"),
            Self::InvalidTextureFlag(v) => write!(f, "invalid DMO1 texture flag {v}"),
            Self::Truncated => write!(f, "truncated DMO1 frame"),
            Self::InvalidUtf8 => write!(f, "string field is not UTF-8"),
            Self::InvalidMenuId(id) => write!(f, "`{id}` is not a namespace:path menu id"),
            Self::StringTooLong(field, len) => {
                write!(f, "{field} of {len} bytes exceeds {MAX_DMO1_STRING_BYTES}")
            }
            Self::TooManySlots(n) => write!(f, "slot count {n} exceeds {MAX_DYNAMIC_MENU_SLOTS}"),
            Self::TooManyBars(n) => write!(f, "bar count {n} exceeds {MAX_DYNAMIC_MENU_BARS}"),
            Self::UnknownSlotKind(tag) => write!(f, "unknown slot kind tag 0x{tag:02x}"),
            Self::UnknownBarKind(tag) => write!(f, "unknown bar kind tag 0x{tag:02x}"),
            Self::SlotIndexOrder { position, index } => {
                write!(f, "slot at position {position} carries index {index}")
            }
            Self::InvalidPanelSize { w, h } => write!(f, "panel {w}x{h} is out of range"),
            Self::InvalidBarSide { w, h } => write!(f, "bar {w}x{h} is out of range"),
            Self::CoordinateOutOfRange(v) => {
                write!(f, "coordinate {v} is outside ±{MAX_DYNAMIC_MENU_COORD}")
            }
            Self::PropertyIndexOutOfRange(v) => {
                write!(f, "DataSlot index {v} does not fit i16")
            }
            Self::TrailingBytes(n) => write!(f, "{n} trailing bytes after last bar"),
        }
    }
}

impl std::error::Error for Dmo1Error {}

/// Fail-closed structural validation shared by both encoder and decoder.
pub fn validate_dmo1_frame(frame: &Dmo1Frame) -> Result<(), Dmo1Error> {
    if frame.slots.len() > MAX_DYNAMIC_MENU_SLOTS {
        return Err(Dmo1Error::TooManySlots(frame.slots.len()));
    }
    if frame.bars.len() > MAX_DYNAMIC_MENU_BARS {
        return Err(Dmo1Error::TooManyBars(frame.bars.len()));
    }
    for (field, text) in [
        ("menu_id", Some(frame.menu_id.as_str())),
        ("title", Some(frame.title.as_str())),
        ("texture", frame.texture.as_deref()),
    ] {
        if let Some(text) = text {
            if text.len() > MAX_DMO1_STRING_BYTES {
                return Err(Dmo1Error::StringTooLong(field, text.len()));
            }
        }
    }
    if crate::id::ResourceLocation::parse(&frame.menu_id).is_err() {
        return Err(Dmo1Error::InvalidMenuId(frame.menu_id.clone()));
    }
    if !(1..=MAX_DYNAMIC_MENU_PANEL).contains(&frame.panel_w)
        || !(1..=MAX_DYNAMIC_MENU_PANEL).contains(&frame.panel_h)
    {
        return Err(Dmo1Error::InvalidPanelSize {
            w: frame.panel_w,
            h: frame.panel_h,
        });
    }
    for (position, slot) in frame.slots.iter().enumerate() {
        if usize::from(slot.index) != position {
            return Err(Dmo1Error::SlotIndexOrder {
                position,
                index: slot.index,
            });
        }
        for coordinate in [slot.x, slot.y] {
            if !(-MAX_DYNAMIC_MENU_COORD..=MAX_DYNAMIC_MENU_COORD).contains(&coordinate) {
                return Err(Dmo1Error::CoordinateOutOfRange(coordinate));
            }
        }
    }
    for bar in &frame.bars {
        if bar.w == 0
            || bar.h == 0
            || bar.w > MAX_DYNAMIC_MENU_BAR_SIDE
            || bar.h > MAX_DYNAMIC_MENU_BAR_SIDE
        {
            return Err(Dmo1Error::InvalidBarSide { w: bar.w, h: bar.h });
        }
        for coordinate in [bar.x, bar.y] {
            if !(-MAX_DYNAMIC_MENU_COORD..=MAX_DYNAMIC_MENU_COORD).contains(&coordinate) {
                return Err(Dmo1Error::CoordinateOutOfRange(coordinate));
            }
        }
        for property in [bar.property, bar.max_property] {
            if property > i16::MAX as u16 {
                return Err(Dmo1Error::PropertyIndexOutOfRange(property));
            }
        }
    }
    Ok(())
}

fn push_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_i16(out: &mut Vec<u8>, v: i16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_str(out: &mut Vec<u8>, s: &str) {
    push_u16(out, s.len() as u16);
    out.extend_from_slice(s.as_bytes());
}

/// Encodes `frame` into its canonical `DMO1` wire payload.
pub fn encode_dmo1_frame(frame: &Dmo1Frame) -> Result<Vec<u8>, Dmo1Error> {
    validate_dmo1_frame(frame)?;
    let mut out = Vec::with_capacity(
        24 + frame.menu_id.len() + frame.slots.len() * 7 + frame.bars.len() * 13,
    );
    out.extend_from_slice(&DMO1_MAGIC);
    out.push(DMO1_VERSION);
    out.push(0); // reserved flags
    out.push(frame.window_id);
    push_str(&mut out, &frame.menu_id);
    push_str(&mut out, &frame.title);
    push_u16(&mut out, frame.panel_w);
    push_u16(&mut out, frame.panel_h);
    match &frame.texture {
        Some(texture) => {
            out.push(1);
            push_str(&mut out, texture);
        }
        None => out.push(0),
    }
    push_u16(&mut out, frame.slots.len() as u16);
    for slot in &frame.slots {
        push_u16(&mut out, slot.index);
        push_i16(&mut out, slot.x);
        push_i16(&mut out, slot.y);
        out.push(slot.kind.wire_tag());
    }
    push_u16(&mut out, frame.bars.len() as u16);
    for bar in &frame.bars {
        push_u16(&mut out, bar.property);
        push_u16(&mut out, bar.max_property);
        out.push(bar.kind.wire_tag());
        push_i16(&mut out, bar.x);
        push_i16(&mut out, bar.y);
        push_u16(&mut out, bar.w);
        push_u16(&mut out, bar.h);
    }
    Ok(out)
}

struct WireReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> WireReader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Dmo1Error> {
        let end = self.pos.checked_add(n).ok_or(Dmo1Error::Truncated)?;
        let slice = self.bytes.get(self.pos..end).ok_or(Dmo1Error::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, Dmo1Error> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, Dmo1Error> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn i16(&mut self) -> Result<i16, Dmo1Error> {
        let b = self.take(2)?;
        Ok(i16::from_le_bytes([b[0], b[1]]))
    }

    fn string(&mut self, field: &'static str) -> Result<String, Dmo1Error> {
        let len = usize::from(self.u16()?);
        if len > MAX_DMO1_STRING_BYTES {
            return Err(Dmo1Error::StringTooLong(field, len));
        }
        let raw = self.take(len)?;
        std::str::from_utf8(raw)
            .map(str::to_owned)
            .map_err(|_| Dmo1Error::InvalidUtf8)
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }
}

/// Decodes a `DMO1` frame wire payload, enforcing every structural bound.
pub fn decode_dmo1_frame(bytes: &[u8]) -> Result<Dmo1Frame, Dmo1Error> {
    let mut r = WireReader { bytes, pos: 0 };
    if r.take(4)? != DMO1_MAGIC {
        return Err(Dmo1Error::BadMagic);
    }
    let version = r.u8()?;
    if version != DMO1_VERSION {
        return Err(Dmo1Error::UnsupportedVersion(version));
    }
    let flags = r.u8()?;
    if flags != 0 {
        return Err(Dmo1Error::ReservedFlags(flags));
    }
    let window_id = r.u8()?;
    let menu_id = r.string("menu_id")?;
    let title = r.string("title")?;
    let panel_w = r.u16()?;
    let panel_h = r.u16()?;
    let texture = match r.u8()? {
        0 => None,
        1 => Some(r.string("texture")?),
        other => return Err(Dmo1Error::InvalidTextureFlag(other)),
    };
    let slot_count = usize::from(r.u16()?);
    if slot_count > MAX_DYNAMIC_MENU_SLOTS {
        return Err(Dmo1Error::TooManySlots(slot_count));
    }
    let mut slots = Vec::with_capacity(slot_count.min(64));
    for _ in 0..slot_count {
        slots.push(Dmo1Slot {
            index: r.u16()?,
            x: r.i16()?,
            y: r.i16()?,
            kind: Dmo1SlotKind::from_wire_tag(r.u8()?)?,
        });
    }
    let bar_count = usize::from(r.u16()?);
    if bar_count > MAX_DYNAMIC_MENU_BARS {
        return Err(Dmo1Error::TooManyBars(bar_count));
    }
    let mut bars = Vec::with_capacity(bar_count.min(16));
    for _ in 0..bar_count {
        bars.push(Dmo1Bar {
            property: r.u16()?,
            max_property: r.u16()?,
            kind: Dmo1BarKind::from_wire_tag(r.u8()?)?,
            x: r.i16()?,
            y: r.i16()?,
            w: r.u16()?,
            h: r.u16()?,
        });
    }
    if r.remaining() != 0 {
        return Err(Dmo1Error::TrailingBytes(r.remaining()));
    }
    let frame = Dmo1Frame {
        menu_id,
        window_id,
        title,
        panel_w,
        panel_h,
        texture,
        slots,
        bars,
    };
    validate_dmo1_frame(&frame)?;
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_bounds_match_dmo1_contract() {
        let frame = Dmo1Frame {
            menu_id: "example:crusher".into(),
            window_id: 7,
            title: "Crusher".into(),
            panel_w: 176,
            panel_h: 166,
            texture: Some("example:textures/gui/crusher.png".into()),
            slots: vec![
                Dmo1Slot {
                    index: 0,
                    x: 56,
                    y: 17,
                    kind: Dmo1SlotKind::Input,
                },
                Dmo1Slot {
                    index: 1,
                    x: 116,
                    y: 35,
                    kind: Dmo1SlotKind::Output,
                },
            ],
            bars: vec![Dmo1Bar {
                property: 0,
                max_property: 1,
                kind: Dmo1BarKind::Arrow,
                x: 79,
                y: 34,
                w: 24,
                h: 17,
            }],
        };
        let wire = encode_dmo1_frame(&frame).unwrap();
        assert_eq!(decode_dmo1_frame(&wire).unwrap(), frame);
        let mut with_tail = wire.clone();
        with_tail.push(0);
        assert_eq!(decode_dmo1_frame(&with_tail), Err(Dmo1Error::TrailingBytes(1)));
    }
}
