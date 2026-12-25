// SPDX-License-Identifier: LGPL-3.0-or-later
//! The main instruction decoder: one bounded arm per accepted opcode, rejecting every opcode
//! outside the subset table.

use super::*;

/// Two-pass decode: pass 1 knows only byte offsets (the instruction
/// boundary map is still being built), so branch operands are recorded
/// as raw byte targets in `ctx.branches` and resolved in pass 2. Operand
/// *bounds* (`in-range` + on a code offset) are checked in pass 2.
///
/// # Historical opcode debt (narrow profile only)
///
/// The original narrow table decoded `0x85` as `i2f`, `0x86` as `f2i`,
/// `0x94` as `fcmpl`, and `0x95` as `fcmpg`. JVMS §6.5 numbers those
/// `i2l`, `i2f`, `lcmp`, and `fcmpl` respectively. The narrow profile
/// keeps the historical reading byte-for-byte (existing callers and
/// pinned tests depend on it); the widened profile decodes the JVMS
/// meaning. `verify_subset_method` therefore cannot be silently widened —
/// a caller that wants correct conversions asks for `verify_wide_method`.
fn decode_insn(ctx: &mut DecodeCtx<'_>, offset: usize) -> DResult<Decoded> {
    let code = ctx.code;
    let cp = ctx.cp;
    let profile = ctx.profile;
    let wide = profile == WidenProfile::Wide;
    let opcode = code[offset];
    let at = offset;
    // The Tier-2 contract gate: an opcode outside
    // [`TIER2_SUPPORTED_OPCODES`] never decodes, so the table below and the
    // `match opcode` arms cannot drift apart in the accepting direction.
    if !tier2_supported_opcode(opcode) {
        return Err(verr(VmError::DisallowedOpcode { offset: at, opcode }));
    }
    if !wide && is_wide_opcode(opcode) {
        return Err(verr(VmError::DisallowedOpcode { offset: at, opcode }));
    }
    let operand_u1 = |i: usize| -> DResult<u8> { operand_u1_at(code, at, i) };
    let operand_u2 = || -> DResult<u16> {
        let hi = operand_u1(0)?;
        let lo = operand_u1(1)?;
        Ok(u16::from_be_bytes([hi, lo]))
    };
    let operand_s2 = || -> DResult<i16> { Ok(operand_u2()? as i16) };

    Ok(match opcode {
        0x00 => Decoded {
            insn: Insn::Nop,
            width: 1,
        },
        0x01 => Decoded {
            insn: Insn::AConstNull,
            width: 1,
        },
        0x02..=0x08 => Decoded {
            insn: Insn::IConst(i32::from(opcode) - 3),
            width: 1,
        },
        0x09 => Decoded {
            insn: Insn::Ldc2(Ldc2Const::Long(0)),
            width: 1,
        },
        0x0A => Decoded {
            insn: Insn::Ldc2(Ldc2Const::Long(1)),
            width: 1,
        },
        0x0B..=0x0D => Decoded {
            insn: Insn::FConst(f32::from(opcode - 0x0B)),
            width: 1,
        },
        0x0E => Decoded {
            insn: Insn::Ldc2(Ldc2Const::Double(0.0)),
            width: 1,
        },
        0x0F => Decoded {
            insn: Insn::Ldc2(Ldc2Const::Double(1.0)),
            width: 1,
        },
        0x10 => Decoded {
            insn: Insn::IConst(i32::from(operand_u1(0)? as i8)),
            width: 2,
        },
        0x11 => Decoded {
            insn: Insn::IConst(i32::from(operand_s2()?)),
            width: 3,
        },
        0x12 => {
            let index = u16::from(operand_u1(0)?);
            Decoded {
                insn: decode_ldc(cp, wide, at, index)?,
                width: 2,
            }
        }
        0x13 => {
            let index = operand_u2()?;
            Decoded {
                insn: decode_ldc(cp, wide, at, index)?,
                width: 3,
            }
        }
        0x14 => {
            let index = operand_u2()?;
            Decoded {
                insn: Insn::Ldc2(cp_ldc2(cp, at, index)?),
                width: 3,
            }
        }
        0x15 => Decoded {
            insn: Insn::ILoad(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x16 => Decoded {
            insn: Insn::LLoad(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x17 => Decoded {
            insn: Insn::FLoad(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x18 => Decoded {
            insn: Insn::DLoad(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x19 => Decoded {
            insn: Insn::ALoad(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x1A..=0x1D => Decoded {
            insn: Insn::ILoad(usize::from(opcode) - 0x1A),
            width: 1,
        },
        0x1E..=0x21 => Decoded {
            insn: Insn::LLoad(usize::from(opcode) - 0x1E),
            width: 1,
        },
        0x22..=0x25 => Decoded {
            insn: Insn::FLoad(usize::from(opcode) - 0x22),
            width: 1,
        },
        0x26..=0x29 => Decoded {
            insn: Insn::DLoad(usize::from(opcode) - 0x26),
            width: 1,
        },
        0x2A..=0x2D => Decoded {
            insn: Insn::ALoad(usize::from(opcode) - 0x2A),
            width: 1,
        },
        0x2E..=0x35 => Decoded {
            // iaload/laload/faload/daload/aaload/baload/caload/saload — the
            // element kind comes from the opcode itself (JVMS §6.5).
            insn: Insn::ArrayLoad(array_kind_of_load(opcode)),
            width: 1,
        },
        0x36 => Decoded {
            insn: Insn::IStore(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x37 => Decoded {
            insn: Insn::LStore(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x38 => Decoded {
            insn: Insn::FStore(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x39 => Decoded {
            insn: Insn::DStore(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x3A => Decoded {
            insn: Insn::AStore(usize::from(operand_u1(0)?)),
            width: 2,
        },
        0x3B..=0x3E => Decoded {
            insn: Insn::IStore(usize::from(opcode) - 0x3B),
            width: 1,
        },
        0x3F..=0x42 => Decoded {
            insn: Insn::LStore(usize::from(opcode) - 0x3F),
            width: 1,
        },
        0x43..=0x46 => Decoded {
            insn: Insn::FStore(usize::from(opcode) - 0x43),
            width: 1,
        },
        0x47..=0x4A => Decoded {
            insn: Insn::DStore(usize::from(opcode) - 0x47),
            width: 1,
        },
        0x4B..=0x4E => Decoded {
            insn: Insn::AStore(usize::from(opcode) - 0x4B),
            width: 1,
        },
        0x4F..=0x56 => Decoded {
            // iastore/lastore/fastore/dastore/aastore/bastore/castore/
            // sastore.
            insn: Insn::ArrayStore(array_kind_of_store(opcode)),
            width: 1,
        },
        0x57 => Decoded {
            insn: Insn::Pop,
            width: 1,
        },
        0x58 => Decoded {
            insn: Insn::Pop2,
            width: 1,
        },
        0x59 => Decoded {
            insn: Insn::Dup,
            width: 1,
        },
        0x5A => Decoded {
            insn: Insn::DupX1,
            width: 1,
        },
        0x5B => Decoded {
            insn: Insn::DupX2,
            width: 1,
        },
        0x5C => Decoded {
            insn: Insn::Dup2,
            width: 1,
        },
        0x5D => Decoded {
            insn: Insn::Dup2X1,
            width: 1,
        },
        0x5E => Decoded {
            insn: Insn::Dup2X2,
            width: 1,
        },
        0x5F => Decoded {
            insn: Insn::Swap,
            width: 1,
        },
        0x60 => Decoded {
            insn: Insn::IAdd,
            width: 1,
        },
        0x61 => Decoded {
            insn: Insn::LAdd,
            width: 1,
        },
        0x62 => Decoded {
            insn: Insn::FAdd,
            width: 1,
        },
        0x63 => Decoded {
            insn: Insn::DAdd,
            width: 1,
        },
        0x64 => Decoded {
            insn: Insn::ISub,
            width: 1,
        },
        0x65 => Decoded {
            insn: Insn::LSub,
            width: 1,
        },
        0x66 => Decoded {
            insn: Insn::FSub,
            width: 1,
        },
        0x67 => Decoded {
            insn: Insn::DSub,
            width: 1,
        },
        0x68 => Decoded {
            insn: Insn::IMul,
            width: 1,
        },
        0x69 => Decoded {
            insn: Insn::LMul,
            width: 1,
        },
        0x6A => Decoded {
            insn: Insn::FMul,
            width: 1,
        },
        0x6B => Decoded {
            insn: Insn::DMul,
            width: 1,
        },
        0x6C => Decoded {
            insn: Insn::IDiv,
            width: 1,
        },
        0x6D => Decoded {
            insn: Insn::LDiv,
            width: 1,
        },
        0x6E => Decoded {
            insn: Insn::FDiv,
            width: 1,
        },
        0x6F => Decoded {
            insn: Insn::DDiv,
            width: 1,
        },
        0x70 => Decoded {
            insn: Insn::IRem,
            width: 1,
        },
        0x71 => Decoded {
            insn: Insn::LRem,
            width: 1,
        },
        0x72 => Decoded {
            insn: Insn::FRem,
            width: 1,
        },
        0x73 => Decoded {
            insn: Insn::DRem,
            width: 1,
        },
        0x74 => Decoded {
            insn: Insn::INeg,
            width: 1,
        },
        0x75 => Decoded {
            insn: Insn::LNeg,
            width: 1,
        },
        0x76 => Decoded {
            insn: Insn::FNeg,
            width: 1,
        },
        0x77 => Decoded {
            insn: Insn::DNeg,
            width: 1,
        },
        0x78 => Decoded {
            insn: Insn::IShl,
            width: 1,
        },
        0x7A => Decoded {
            insn: Insn::IShr,
            width: 1,
        },
        0x7C => Decoded {
            insn: Insn::IUShr,
            width: 1,
        },
        0x7E => Decoded {
            insn: Insn::IAnd,
            width: 1,
        },
        0x80 => Decoded {
            insn: Insn::IOr,
            width: 1,
        },
        0x82 => Decoded {
            insn: Insn::IXor,
            width: 1,
        },
        0x79 => Decoded {
            insn: Insn::LShl,
            width: 1,
        },
        0x7B => Decoded {
            insn: Insn::LShr,
            width: 1,
        },
        0x7D => Decoded {
            insn: Insn::LUShr,
            width: 1,
        },
        0x7F => Decoded {
            insn: Insn::LAnd,
            width: 1,
        },
        0x81 => Decoded {
            insn: Insn::LOr,
            width: 1,
        },
        0x83 => Decoded {
            insn: Insn::LXor,
            width: 1,
        },
        0x84 => {
            let slot = usize::from(operand_u1(0)?);
            let delta = i32::from(operand_u1(1)? as i8);
            Decoded {
                insn: Insn::IInc { slot, delta },
                width: 3,
            }
        }
        // 0x85/0x86: historical narrow reading is `i2f`/`f2i`; the JVMS
        // reading is `i2l`/`i2f`. See the decoder doc comment.
        0x85 => Decoded {
            insn: if wide { Insn::I2L } else { Insn::I2F },
            width: 1,
        },
        0x86 => Decoded {
            insn: if wide { Insn::I2F } else { Insn::F2I },
            width: 1,
        },
        0x87 => Decoded {
            insn: Insn::I2D,
            width: 1,
        },
        0x88 => Decoded {
            insn: Insn::L2I,
            width: 1,
        },
        0x89 => Decoded {
            insn: Insn::L2F,
            width: 1,
        },
        0x8A => Decoded {
            insn: Insn::L2D,
            width: 1,
        },
        0x8B => Decoded {
            insn: Insn::F2I,
            width: 1,
        },
        0x8C => Decoded {
            insn: Insn::F2L,
            width: 1,
        },
        0x8D => Decoded {
            insn: Insn::F2D,
            width: 1,
        },
        0x8E => Decoded {
            insn: Insn::D2I,
            width: 1,
        },
        0x8F => Decoded {
            insn: Insn::D2L,
            width: 1,
        },
        0x90 => Decoded {
            insn: Insn::D2F,
            width: 1,
        },
        0x91 => Decoded {
            insn: Insn::I2B,
            width: 1,
        },
        0x92 => Decoded {
            insn: Insn::I2C,
            width: 1,
        },
        0x93 => Decoded {
            insn: Insn::I2S,
            width: 1,
        },
        // 0x94/0x95: historical narrow reading is `fcmpl`/`fcmpg`; the
        // JVMS reading is `lcmp`/`fcmpl`. See the decoder doc comment.
        0x94 => Decoded {
            insn: if wide { Insn::LCmp } else { Insn::FCmpL },
            width: 1,
        },
        0x95 => Decoded {
            insn: if wide { Insn::FCmpL } else { Insn::FCmpG },
            width: 1,
        },
        0x96 => Decoded {
            insn: Insn::FCmpG,
            width: 1,
        },
        0x97 => Decoded {
            insn: Insn::DCmpL,
            width: 1,
        },
        0x98 => Decoded {
            insn: Insn::DCmpG,
            width: 1,
        },
        0x99..=0xA7 => {
            let delta = operand_s2()?;
            let target = at as i64 + i64::from(delta);
            if !(0..code.len() as i64).contains(&target) {
                return Err(verr(VmError::BadBranchTarget { offset: at, target }));
            }
            ctx.branches.push(BranchRef {
                at,
                target: target as usize,
                slot: BranchSlot::Only,
            });
            let op = match opcode {
                0x99 | 0x9F | 0xA5 => CmpOp::Eq,
                0x9A | 0xA0 | 0xA6 => CmpOp::Ne,
                0x9B | 0xA1 => CmpOp::Lt,
                0x9C | 0xA2 => CmpOp::Ge,
                0x9D | 0xA3 => CmpOp::Gt,
                _ => CmpOp::Le,
            };
            let insn = match opcode {
                0x99..=0x9E => Insn::If {
                    op,
                    target: usize::MAX,
                },
                0x9F..=0xA4 => Insn::IfICmp {
                    op,
                    target: usize::MAX,
                },
                0xA5 | 0xA6 => Insn::IfACmp {
                    op,
                    target: usize::MAX,
                },
                _ => Insn::Goto { target: usize::MAX },
            };
            Decoded { insn, width: 3 }
        }
        0xC6 | 0xC7 => {
            let delta = operand_s2()?;
            let target = at as i64 + i64::from(delta);
            if !(0..code.len() as i64).contains(&target) {
                return Err(verr(VmError::BadBranchTarget { offset: at, target }));
            }
            ctx.branches.push(BranchRef {
                at,
                target: target as usize,
                slot: BranchSlot::Only,
            });
            Decoded {
                insn: Insn::IfNull {
                    target: usize::MAX,
                    non_null: opcode == 0xC7,
                },
                width: 3,
            }
        }
        0xC8 => {
            // `goto_w`: a four-byte relative target, same semantics as `goto`.
            let delta = read_s4(code, at, at + 1)?;
            let target = at as i64 + i64::from(delta);
            if !(0..code.len() as i64).contains(&target) {
                return Err(verr(VmError::BadBranchTarget { offset: at, target }));
            }
            ctx.branches.push(BranchRef {
                at,
                target: target as usize,
                slot: BranchSlot::Only,
            });
            Decoded {
                insn: Insn::Goto { target: usize::MAX },
                width: 5,
            }
        }
        0xAA => {
            let mut pos = skip_switch_padding(code, at)?;
            let default = read_s4(code, at, pos)?;
            pos += 4;
            let low = read_s4(code, at, pos)?;
            pos += 4;
            let high = read_s4(code, at, pos)?;
            pos += 4;
            if high < low {
                return Err(verr(VmError::MalformedSwitch { offset: at }));
            }
            let count = i64::from(high) - i64::from(low) + 1;
            if count <= 0 || count > MAX_CODE_LENGTH as i64 {
                return Err(verr(VmError::MalformedSwitch { offset: at }));
            }
            let count = count as usize;
            let mut targets = Vec::with_capacity(count);
            for index in 0..count {
                let rel = read_s4(code, at, pos)?;
                pos += 4;
                let target = at as i64 + i64::from(rel);
                if !(0..code.len() as i64).contains(&target) {
                    return Err(verr(VmError::BadBranchTarget { offset: at, target }));
                }
                ctx.branches.push(BranchRef {
                    at,
                    target: target as usize,
                    slot: BranchSlot::TableIndex(index),
                });
                targets.push(usize::MAX);
            }
            let target = at as i64 + i64::from(default);
            if !(0..code.len() as i64).contains(&target) {
                return Err(verr(VmError::BadBranchTarget { offset: at, target }));
            }
            ctx.branches.push(BranchRef {
                at,
                target: target as usize,
                slot: BranchSlot::TableDefault,
            });
            Decoded {
                insn: Insn::TableSwitch {
                    min: low,
                    targets,
                    default: usize::MAX,
                },
                width: pos - at,
            }
        }
        0xAB => {
            let mut pos = skip_switch_padding(code, at)?;
            let default = read_s4(code, at, pos)?;
            pos += 4;
            let pairs = read_s4(code, at, pos)?;
            pos += 4;
            if pairs < 0 || i64::from(pairs) > MAX_CODE_LENGTH as i64 {
                return Err(verr(VmError::MalformedSwitch { offset: at }));
            }
            let pairs = pairs as usize;
            let mut keys: Vec<i32> = Vec::with_capacity(pairs);
            let mut targets = Vec::with_capacity(pairs);
            for index in 0..pairs {
                let key = read_s4(code, at, pos)?;
                pos += 4;
                let rel = read_s4(code, at, pos)?;
                pos += 4;
                // JVMS §6.5: `match` keys are sorted ascending and unique.
                if let Some(previous) = keys.last() {
                    if *previous >= key {
                        return Err(verr(VmError::MalformedSwitch { offset: at }));
                    }
                }
                let target = at as i64 + i64::from(rel);
                if !(0..code.len() as i64).contains(&target) {
                    return Err(verr(VmError::BadBranchTarget { offset: at, target }));
                }
                keys.push(key);
                ctx.branches.push(BranchRef {
                    at,
                    target: target as usize,
                    slot: BranchSlot::LookupIndex(index),
                });
                targets.push(usize::MAX);
            }
            let target = at as i64 + i64::from(default);
            if !(0..code.len() as i64).contains(&target) {
                return Err(verr(VmError::BadBranchTarget { offset: at, target }));
            }
            ctx.branches.push(BranchRef {
                at,
                target: target as usize,
                slot: BranchSlot::LookupDefault,
            });
            Decoded {
                insn: Insn::LookupSwitch {
                    keys,
                    targets,
                    default: usize::MAX,
                },
                width: pos - at,
            }
        }
        0xAC => Decoded {
            insn: Insn::IReturn,
            width: 1,
        },
        0xAD => Decoded {
            insn: Insn::LReturn,
            width: 1,
        },
        0xAE => Decoded {
            insn: Insn::FReturn,
            width: 1,
        },
        0xAF => Decoded {
            insn: Insn::DReturn,
            width: 1,
        },
        0xB0 => Decoded {
            insn: Insn::AReturn,
            width: 1,
        },
        0xB1 => Decoded {
            insn: Insn::Return,
            width: 1,
        },
        0xB2..=0xB5 => {
            let index = operand_u2()?;
            decode_field(ctx, at, opcode, index)?
        }
        0xB6 | 0xB8 | 0xB9 => {
            let index = operand_u2()?;
            decode_invoke(ctx, at, opcode, index)?
        }
        0xB7 => {
            let index = operand_u2()?;
            decode_invoke_special(ctx, at, index)?
        },
        0xBA => {
            let index = operand_u2()?;
            let zero_a = operand_u1(2)?;
            let zero_b = operand_u1(3)?;
            decode_invoke_dynamic(ctx, at, index, zero_a, zero_b)?
        },
        0xBB => {
            let index = operand_u2()?;
            decode_new(ctx, at, index)?
        },
        0xBC => {
            let atype = operand_u1(0)?;
            let Some(kind) = ArrayKind::from_atype(atype) else {
                return Err(verr(VmError::Malformed("newarray atype")));
            };
            Decoded {
                insn: Insn::NewArray {
                    kind,
                    element_class: None,
                },
                width: 2,
            }
        },
        0xBD => {
            // `anewarray` names its element class; retain it in the arena so
            // `checkcast`/`instanceof` on reference arrays resolve accurately.
            let index = operand_u2()?;
            let element_class = cp.class_name(index, "anewarray class")?.to_string();
            if let Some(base) = strip_array_base_class(&element_class) {
                if is_forbidden_class(base) && !is_safe_type_check_target(base) {
                    return Err(verr(VmError::ForbiddenHostClass {
                        offset: at,
                        class: element_class,
                    }));
                }
            }
            Decoded {
                insn: Insn::NewArray {
                    kind: ArrayKind::Ref,
                    element_class: Some(element_class),
                },
                width: 3,
            }
        },
        0xBE => Decoded {
            insn: Insn::ArrayLength,
            width: 1,
        },
        0xBF => Decoded {
            insn: Insn::AThrow,
            width: 1,
        },
        0xC0 => {
            let index = operand_u2()?;
            decode_type_check(ctx, at, index, false)?
        },
        0xC1 => {
            let index = operand_u2()?;
            decode_type_check(ctx, at, index, true)?
        },
        0xC2 => Decoded {
            insn: Insn::MonitorEnter,
            width: 1,
        },
        0xC3 => Decoded {
            insn: Insn::MonitorExit,
            width: 1,
        },
        0xC4 => {
            let sub = operand_u1(0)?;
            let idx = usize::from(u16::from_be_bytes([operand_u1(1)?, operand_u1(2)?]));
            match sub {
                0x15 => Decoded { insn: Insn::ILoad(idx), width: 4 },
                0x16 => Decoded { insn: Insn::LLoad(idx), width: 4 },
                0x17 => Decoded { insn: Insn::FLoad(idx), width: 4 },
                0x18 => Decoded { insn: Insn::DLoad(idx), width: 4 },
                0x19 => Decoded { insn: Insn::ALoad(idx), width: 4 },
                0x36 => Decoded { insn: Insn::IStore(idx), width: 4 },
                0x37 => Decoded { insn: Insn::LStore(idx), width: 4 },
                0x38 => Decoded { insn: Insn::FStore(idx), width: 4 },
                0x39 => Decoded { insn: Insn::DStore(idx), width: 4 },
                0x3A => Decoded { insn: Insn::AStore(idx), width: 4 },
                0x84 => {
                    let delta = i32::from(i16::from_be_bytes([operand_u1(3)?, operand_u1(4)?]));
                    Decoded {
                        insn: Insn::IInc { slot: idx, delta },
                        width: 6,
                    }
                }
                other => {
                    return Err(verr(VmError::DisallowedOpcode {
                        offset: at,
                        opcode: other,
                    }))
                }
            }
        },
        0xC5 => {
            let index = operand_u2()?;
            let dims = operand_u1(2)?;
            let element_class = cp.class_name(index, "multianewarray class")?.to_string();
            let array_dims = element_class.bytes().take_while(|&b| b == b'[').count();
            if dims == 0 || usize::from(dims) > array_dims || dims > 8 {
                return Err(verr(VmError::Malformed("multianewarray dimensions")));
            }
            if let Some(base) = strip_array_base_class(&element_class) {
                if is_forbidden_class(base) && !is_safe_type_check_target(base) {
                    return Err(verr(VmError::ForbiddenHostClass {
                        offset: at,
                        class: element_class,
                    }));
                }
            }
            Decoded {
                insn: Insn::MultiANewArray {
                    element_class,
                    dims,
                },
                width: 4,
            }
        },
        other => {
            return Err(verr(VmError::DisallowedOpcode {
                offset: at,
                opcode: other,
            }))
        }
    })
}

/// Decode one `ldc`/`ldc_w` constant. Widened mode additionally allows
/// non-forbidden `CONSTANT_Class` literals as non-reflective `ClassToken`s.
fn decode_ldc(cp: &ConstantPool, wide: bool, at: usize, index: u16) -> DResult<Insn> {
    Ok(match cp.entry(index, "ldc constant")? {
        CpEntry::Integer(v) => Insn::Ldc(LdcConst::Int(*v)),
        CpEntry::Float(v) => Insn::Ldc(LdcConst::Float(*v)),
        CpEntry::String { utf8_index } => {
            Insn::Ldc(LdcConst::Str(cp.utf8(*utf8_index, "ldc string")?.to_string()))
        }
        CpEntry::Class { name_index } if wide => {
            let internal = cp.utf8(*name_index, "ldc class")?;
            let mut base = internal.trim_start_matches('[');
            if let Some(inner) = base.strip_prefix('L').and_then(|s| s.strip_suffix(';')) {
                base = inner;
            }
            if is_forbidden_class(base) && !is_safe_type_check_target(base) {
                return Err(verr(VmError::ForbiddenHostClass {
                    offset: at,
                    class: internal.to_string(),
                }));
            }
            Insn::LdcClass(internal.to_string())
        }
        _ => {
            return Err(verr(VmError::BadConstantKind {
                offset: at,
                ctx: "ldc (only int/float/string constants load)",
            }))
        }
    })
}

/// Decode one `ldc2_w` constant (`CONSTANT_Long`/`CONSTANT_Double`).
fn cp_ldc2(cp: &ConstantPool, at: usize, index: u16) -> DResult<Ldc2Const> {
    match cp.entry(index, "ldc2_w constant")? {
        CpEntry::Long(v) => Ok(Ldc2Const::Long(*v)),
        CpEntry::Double(v) => Ok(Ldc2Const::Double(*v)),
        _ => Err(verr(VmError::BadConstantKind {
            offset: at,
            ctx: "ldc2_w (only long/double constants load)",
        })),
    }
}
