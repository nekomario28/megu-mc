// SPDX-License-Identifier: LGPL-3.0-or-later
//! JOML math execution plus the time-unit, UUID, Base64, and literal-pattern helpers it shares
//! with the extension executor.

use super::*;

pub(super) fn execute_joml_math_op(
    op: JomlMathOp,
    stack: &mut Vec<WideValue>,
    slots: &mut usize,
    max_stack: usize,
) -> Result<(), VmError> {
    let pop_f = |s: &mut Vec<WideValue>, sl: &mut usize| -> Result<f32, VmError> {
        let v = s.pop().ok_or(VmError::StackUnderflow)?;
        *sl = sl.saturating_sub(v.ty().slot_width());
        match v {
            WideValue::Float(f) => Ok(f),
            _ => Err(VmError::TypeMismatch("expected float")),
        }
    };
    let pop_d = |s: &mut Vec<WideValue>, sl: &mut usize| -> Result<f64, VmError> {
        let v = s.pop().ok_or(VmError::StackUnderflow)?;
        *sl = sl.saturating_sub(v.ty().slot_width());
        match v {
            WideValue::Double(d) => Ok(d),
            _ => Err(VmError::TypeMismatch("expected double")),
        }
    };
    let pop_i = |s: &mut Vec<WideValue>, sl: &mut usize| -> Result<i32, VmError> {
        let v = s.pop().ok_or(VmError::StackUnderflow)?;
        *sl = sl.saturating_sub(v.ty().slot_width());
        match v {
            WideValue::Int(i) => Ok(i),
            _ => Err(VmError::TypeMismatch("expected int")),
        }
    };
    let pop_l = |s: &mut Vec<WideValue>, sl: &mut usize| -> Result<i64, VmError> {
        let v = s.pop().ok_or(VmError::StackUnderflow)?;
        *sl = sl.saturating_sub(v.ty().slot_width());
        match v {
            WideValue::Long(l) => Ok(l),
            _ => Err(VmError::TypeMismatch("expected long")),
        }
    };
    let res: WideValue = match op {
        JomlMathOp::AbsF => WideValue::Float(pop_f(stack, slots)?.abs()),
        JomlMathOp::AbsD => WideValue::Double(pop_d(stack, slots)?.abs()),
        JomlMathOp::AbsI => WideValue::Int(pop_i(stack, slots)?.wrapping_abs()),
        JomlMathOp::MinF => {
            let b = pop_f(stack, slots)?;
            let a = pop_f(stack, slots)?;
            WideValue::Float(if a.is_nan() || b.is_nan() { f32::NAN } else if a < b { a } else { b })
        }
        JomlMathOp::MinD => {
            let b = pop_d(stack, slots)?;
            let a = pop_d(stack, slots)?;
            WideValue::Double(if a.is_nan() || b.is_nan() { f64::NAN } else if a < b { a } else { b })
        }
        JomlMathOp::MinI => {
            let b = pop_i(stack, slots)?;
            let a = pop_i(stack, slots)?;
            WideValue::Int(a.min(b))
        }
        JomlMathOp::MaxF => {
            let b = pop_f(stack, slots)?;
            let a = pop_f(stack, slots)?;
            WideValue::Float(if a.is_nan() || b.is_nan() { f32::NAN } else if a > b { a } else { b })
        }
        JomlMathOp::MaxD => {
            let b = pop_d(stack, slots)?;
            let a = pop_d(stack, slots)?;
            WideValue::Double(if a.is_nan() || b.is_nan() { f64::NAN } else if a > b { a } else { b })
        }
        JomlMathOp::MaxI => {
            let b = pop_i(stack, slots)?;
            let a = pop_i(stack, slots)?;
            WideValue::Int(a.max(b))
        }
        JomlMathOp::ClampF => {
            let v = pop_f(stack, slots)?;
            let hi = pop_f(stack, slots)?;
            let lo = pop_f(stack, slots)?;
            WideValue::Float(v.max(lo).min(hi))
        }
        JomlMathOp::ClampD => {
            let v = pop_d(stack, slots)?;
            let hi = pop_d(stack, slots)?;
            let lo = pop_d(stack, slots)?;
            WideValue::Double(v.max(lo).min(hi))
        }
        JomlMathOp::ClampI => {
            let v = pop_i(stack, slots)?;
            let hi = pop_i(stack, slots)?;
            let lo = pop_i(stack, slots)?;
            WideValue::Int(v.max(lo).min(hi))
        }
        JomlMathOp::SinF => WideValue::Float((pop_f(stack, slots)? as f64).sin() as f32),
        JomlMathOp::SinD => WideValue::Double(pop_d(stack, slots)?.sin()),
        JomlMathOp::CosF => WideValue::Float((pop_f(stack, slots)? as f64).cos() as f32),
        JomlMathOp::CosD => WideValue::Double(pop_d(stack, slots)?.cos()),
        JomlMathOp::CosFromSinF => {
            let angle = pop_f(stack, slots)?;
            let _sin = pop_f(stack, slots)?;
            WideValue::Float((angle as f64).cos() as f32)
        }
        JomlMathOp::CosFromSinD => {
            let angle = pop_d(stack, slots)?;
            let _sin = pop_d(stack, slots)?;
            WideValue::Double(angle.cos())
        }
        JomlMathOp::TanF => WideValue::Float((pop_f(stack, slots)? as f64).tan() as f32),
        JomlMathOp::TanD => WideValue::Double(pop_d(stack, slots)?.tan()),
        JomlMathOp::AsinF => WideValue::Float((pop_f(stack, slots)? as f64).asin() as f32),
        JomlMathOp::AsinD => WideValue::Double(pop_d(stack, slots)?.asin()),
        JomlMathOp::AcosF => WideValue::Float((pop_f(stack, slots)? as f64).acos() as f32),
        JomlMathOp::AcosD => WideValue::Double(pop_d(stack, slots)?.acos()),
        JomlMathOp::SafeAsinF => {
            let r = pop_f(stack, slots)?;
            WideValue::Float(if r <= -1.0 {
                -std::f32::consts::FRAC_PI_2
            } else if r >= 1.0 {
                std::f32::consts::FRAC_PI_2
            } else {
                (r as f64).asin() as f32
            })
        }
        JomlMathOp::SafeAsinD => {
            let r = pop_d(stack, slots)?;
            WideValue::Double(if r <= -1.0 {
                -std::f64::consts::FRAC_PI_2
            } else if r >= 1.0 {
                std::f64::consts::FRAC_PI_2
            } else {
                r.asin()
            })
        }
        JomlMathOp::SafeAcosF => {
            let v = pop_f(stack, slots)?;
            WideValue::Float(if v < -1.0 {
                std::f32::consts::PI
            } else if v > 1.0 {
                0.0
            } else {
                (v as f64).acos() as f32
            })
        }
        JomlMathOp::SafeAcosD => {
            let v = pop_d(stack, slots)?;
            WideValue::Double(if v < -1.0 {
                std::f64::consts::PI
            } else if v > 1.0 {
                0.0
            } else {
                v.acos()
            })
        }
        JomlMathOp::Atan2F => {
            let x = pop_f(stack, slots)?;
            let y = pop_f(stack, slots)?;
            WideValue::Float((y as f64).atan2(x as f64) as f32)
        }
        JomlMathOp::Atan2D => {
            let x = pop_d(stack, slots)?;
            let y = pop_d(stack, slots)?;
            WideValue::Double(y.atan2(x))
        }
        JomlMathOp::SqrtF => WideValue::Float((pop_f(stack, slots)? as f64).sqrt() as f32),
        JomlMathOp::SqrtD => WideValue::Double(pop_d(stack, slots)?.sqrt()),
        JomlMathOp::InvSqrtF => WideValue::Float(1.0f32 / (pop_f(stack, slots)? as f64).sqrt() as f32),
        JomlMathOp::InvSqrtD => WideValue::Double(1.0f64 / pop_d(stack, slots)?.sqrt()),
        JomlMathOp::FmaF => {
            let c = pop_f(stack, slots)?;
            let b = pop_f(stack, slots)?;
            let a = pop_f(stack, slots)?;
            WideValue::Float(a.mul_add(b, c))
        }
        JomlMathOp::FmaD => {
            let c = pop_d(stack, slots)?;
            let b = pop_d(stack, slots)?;
            let a = pop_d(stack, slots)?;
            WideValue::Double(a.mul_add(b, c))
        }
        JomlMathOp::LerpF => {
            let t = pop_f(stack, slots)?;
            let b = pop_f(stack, slots)?;
            let a = pop_f(stack, slots)?;
            WideValue::Float((b - a).mul_add(t, a))
        }
        JomlMathOp::LerpD => {
            let t = pop_d(stack, slots)?;
            let b = pop_d(stack, slots)?;
            let a = pop_d(stack, slots)?;
            WideValue::Double((b - a).mul_add(t, a))
        }
        JomlMathOp::FloorF => WideValue::Float(pop_f(stack, slots)?.floor()),
        JomlMathOp::FloorD => WideValue::Double(pop_d(stack, slots)?.floor()),
        JomlMathOp::CeilF => WideValue::Float(pop_f(stack, slots)?.ceil()),
        JomlMathOp::CeilD => WideValue::Double(pop_d(stack, slots)?.ceil()),
        JomlMathOp::RoundF => {
            let f = pop_f(stack, slots)?;
            WideValue::Int(if f.is_nan() { 0 } else { (f + 0.5).floor() as i32 })
        }
        JomlMathOp::RoundD => {
            let d = pop_d(stack, slots)?;
            WideValue::Long(if d.is_nan() { 0 } else { (d + 0.5).floor() as i64 })
        }
        JomlMathOp::RoundHalfDownF => {
            let v = pop_f(stack, slots)?;
            WideValue::Int(if v > 0.0 { (v - 0.5).ceil() as i32 } else { (v + 0.5).floor() as i32 })
        }
        JomlMathOp::RoundHalfDownD => {
            let v = pop_d(stack, slots)?;
            WideValue::Int(if v > 0.0 { (v - 0.5).ceil() as i32 } else { (v + 0.5).floor() as i32 })
        }
        JomlMathOp::RoundHalfEvenF => WideValue::Int(pop_f(stack, slots)?.round_ties_even() as i32),
        JomlMathOp::RoundHalfEvenD => WideValue::Int(pop_d(stack, slots)?.round_ties_even() as i32),
        JomlMathOp::RoundHalfUpF => {
            let v = pop_f(stack, slots)?;
            WideValue::Int(if v > 0.0 { (v + 0.5).floor() as i32 } else { (v - 0.5).ceil() as i32 })
        }
        JomlMathOp::RoundHalfUpD => {
            let v = pop_d(stack, slots)?;
            WideValue::Int(if v > 0.0 { (v + 0.5).floor() as i32 } else { (v - 0.5).ceil() as i32 })
        }
        JomlMathOp::RoundUsingF => {
            let mode = pop_i(stack, slots)?;
            let v = pop_f(stack, slots)?;
            let r = match mode {
                0 => v as i32,
                1 => v.ceil() as i32,
                2 => v.floor() as i32,
                3 => v.round_ties_even() as i32,
                4 => if v > 0.0 { (v - 0.5).ceil() as i32 } else { (v + 0.5).floor() as i32 },
                5 => if v > 0.0 { (v + 0.5).floor() as i32 } else { (v - 0.5).ceil() as i32 },
                _ => return Err(VmError::TypeMismatch("unknown JOML RoundingMode")),
            };
            WideValue::Int(r)
        }
        JomlMathOp::RoundUsingD => {
            let mode = pop_i(stack, slots)?;
            let v = pop_d(stack, slots)?;
            let r = match mode {
                0 => v as i32,
                1 => v.ceil() as i32,
                2 => v.floor() as i32,
                3 => v.round_ties_even() as i32,
                4 => if v > 0.0 { (v - 0.5).ceil() as i32 } else { (v + 0.5).floor() as i32 },
                5 => if v > 0.0 { (v + 0.5).floor() as i32 } else { (v - 0.5).ceil() as i32 },
                _ => return Err(VmError::TypeMismatch("unknown JOML RoundingMode")),
            };
            WideValue::Int(r)
        }
        JomlMathOp::ToRadiansF => WideValue::Float(pop_f(stack, slots)?.to_radians()),
        JomlMathOp::ToRadiansD => WideValue::Double(pop_d(stack, slots)?.to_radians()),
        JomlMathOp::ToDegreesD => WideValue::Double(pop_d(stack, slots)?.to_degrees()),
        JomlMathOp::ExpD => WideValue::Double(pop_d(stack, slots)?.exp()),
        JomlMathOp::SignumF => {
            let v = pop_f(stack, slots)?;
            WideValue::Float(if v == 0.0 || v.is_nan() { v } else { v.signum() })
        }
        JomlMathOp::SignumD => {
            let v = pop_d(stack, slots)?;
            WideValue::Double(if v == 0.0 || v.is_nan() { v } else { v.signum() })
        }
        JomlMathOp::SignumI => WideValue::Int(pop_i(stack, slots)?.signum()),
        JomlMathOp::SignumJ => WideValue::Int(pop_l(stack, slots)?.signum() as i32),
        JomlMathOp::IsFiniteF => WideValue::Int(i32::from(pop_f(stack, slots)?.is_finite())),
        JomlMathOp::IsFiniteD => WideValue::Int(i32::from(pop_d(stack, slots)?.is_finite())),
        JomlMathOp::AbsEqualsOneF => WideValue::Int(i32::from(pop_f(stack, slots)?.abs() == 1.0)),
        JomlMathOp::AbsEqualsOneD => WideValue::Int(i32::from(pop_d(stack, slots)?.abs() == 1.0)),
    };
    *slots += res.ty().slot_width();
    if *slots > max_stack {
        return Err(VmError::VerifyStackOverflow { offset: 0 });
    }
    stack.push(res);
    Ok(())
}

pub(super) fn time_unit_scale(payload: Option<&ArenaPayload>) -> Result<i128, VmError> {
    match payload {
        Some(ArenaPayload::ConstToken {
            class: "java/util/concurrent/TimeUnit",
            tag,
        }) => match *tag {
            "NANOSECONDS" => Ok(1),
            "MICROSECONDS" => Ok(1_000),
            "MILLISECONDS" => Ok(1_000_000),
            "SECONDS" => Ok(1_000_000_000),
            "MINUTES" => Ok(60_000_000_000),
            "HOURS" => Ok(3_600_000_000_000),
            "DAYS" => Ok(86_400_000_000_000),
            _ => Err(VmError::TypeMismatch("unknown TimeUnit constant")),
        },
        _ => Err(VmError::TypeMismatch("expected TimeUnit constant")),
    }
}

pub(super) fn format_uuid_bytes(msb: i64, lsb: i64) -> String {
    let hi = msb as u64;
    let lo = lsb as u64;
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        (hi >> 32) as u32,
        ((hi >> 16) & 0xFFFF) as u16,
        (hi & 0xFFFF) as u16,
        (lo >> 48) as u16,
        lo & 0xFFFF_FFFF_FFFF
    )
}

pub(super) fn parse_uuid_string(s: &str) -> Result<(i64, i64), VmError> {
    let hex: String = s.chars().filter(|&c| c != '-').collect();
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(VmError::TypeMismatch("invalid UUID string"));
    }
    let msb = u64::from_str_radix(&hex[0..16], 16)
        .map_err(|_| VmError::TypeMismatch("invalid UUID msb"))? as i64;
    let lsb = u64::from_str_radix(&hex[16..32], 16)
        .map_err(|_| VmError::TypeMismatch("invalid UUID lsb"))? as i64;
    Ok((msb, lsb))
}

pub(super) fn simple_base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub(super) fn simple_base64_decode(input: &[u8]) -> Result<Vec<u8>, VmError> {
    let val = |b: u8| -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some(u32::from(b - b'A')),
            b'a'..=b'z' => Some(u32::from(b - b'a' + 26)),
            b'0'..=b'9' => Some(u32::from(b - b'0' + 52)),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    };
    let clean: Vec<u8> = input
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if !clean.len().is_multiple_of(4) {
        return Err(VmError::TypeMismatch("invalid base64 length"));
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.chunks(4) {
        let v0 = val(chunk[0]).ok_or(VmError::TypeMismatch("invalid base64 char"))?;
        let v1 = val(chunk[1]).ok_or(VmError::TypeMismatch("invalid base64 char"))?;
        let p2 = chunk[2] == b'=';
        let p3 = chunk[3] == b'=';
        let v2 = if p2 {
            0
        } else {
            val(chunk[2]).ok_or(VmError::TypeMismatch("invalid base64 char"))?
        };
        let v3 = if p3 {
            0
        } else {
            val(chunk[3]).ok_or(VmError::TypeMismatch("invalid base64 char"))?
        };
        let triple = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
        out.push(((triple >> 16) & 0xFF) as u8);
        if !p2 {
            out.push(((triple >> 8) & 0xFF) as u8);
        }
        if !p3 {
            out.push((triple & 0xFF) as u8);
        }
    }
    Ok(out)
}

pub(super) fn unescape_literal_pattern(pat: &str) -> String {
    if let Some(inner) = pat.strip_prefix("\\Q").and_then(|s| s.strip_suffix("\\E")) {
        return inner.to_string();
    }
    let mut out = String::with_capacity(pat.len());
    let mut chars = pat.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(c);
        }
    }
    out
}
