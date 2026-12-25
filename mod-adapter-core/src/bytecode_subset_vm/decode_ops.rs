// SPDX-License-Identifier: LGPL-3.0-or-later
//! The small opcode family decoders: array kinds, `new`, `invokespecial`, type checks, `ldc`,
//! and `invokedynamic` — each one bounds-checks its own operands.

use super::*;

/// Skip the `tableswitch`/`lookupswitch` alignment padding: the default
/// operand starts at the next 4-byte boundary measured from the start of
/// the code array. JVMS §6.5 requires the padding bytes to be zero; a
/// non-zero byte is a malformed switch, not padding.
pub(super) fn skip_switch_padding(code: &[u8], at: usize) -> DResult<usize> {
    let mut pos = at + 1;
    while !pos.is_multiple_of(4) {
        let byte = *code
            .get(pos)
            .ok_or_else(|| verr(VmError::TruncatedInstruction { offset: at }))?;
        if byte != 0 {
            return Err(verr(VmError::MalformedSwitch { offset: at }));
        }
        pos += 1;
    }
    Ok(pos)
}

/// Element kind of one `*aload` (JVMS §6.5 opcode numbers: `iaload` … `saload`).
pub(super) fn array_kind_of_load(opcode: u8) -> ArrayKind {
    match opcode {
        0x2E => ArrayKind::Int,
        0x2F => ArrayKind::Long,
        0x30 => ArrayKind::Float,
        0x31 => ArrayKind::Double,
        0x32 => ArrayKind::Ref,
        0x33 => ArrayKind::Byte,
        0x34 => ArrayKind::Char,
        _ => ArrayKind::Short,
    }
}

/// Element kind of one `*astore` (JVMS §6.5 opcode numbers).
pub(super) fn array_kind_of_store(opcode: u8) -> ArrayKind {
    match opcode {
        0x4F => ArrayKind::Int,
        0x50 => ArrayKind::Long,
        0x51 => ArrayKind::Float,
        0x52 => ArrayKind::Double,
        0x53 => ArrayKind::Ref,
        0x54 => ArrayKind::Byte,
        0x55 => ArrayKind::Char,
        _ => ArrayKind::Short,
    }
}

/// Decode `new`: the class must be a hook-local arena value object, which the
/// loaded shim surface proves by carrying an `<init>` for it.
///
/// This is the whole allocation boundary. `java/lang/Object`,
/// `java/lang/StringBuilder`, reflection targets, IO/network/process classes,
/// and any class the extracted surface does not describe are rejected here —
/// before execution — so the "no arbitrary allocation" property of the VM is
/// unchanged, and only value objects the shim itself constructs become
/// expressible.
pub(super) fn decode_new(ctx: &DecodeCtx<'_>, at: usize, index: u16) -> DResult<Decoded> {
    let class = ctx.cp.class_name(index, "new class")?;
    if is_forbidden_class(class) && !is_pure_in_memory_io_class(class) {
        return Err(verr(VmError::ForbiddenHostClass {
            offset: at,
            class: class.to_string(),
        }));
    }
    if ctx.profile == WidenProfile::Wide && is_client_or_datagen_trap_class(class) {
        return Ok(Decoded {
            insn: Insn::ClientOnlyTrap {
                owner: class.to_string(),
                member: "<new>".to_string(),
                pops: 0,
                push_slots: 1,
                elem_pops: 0,
                elem_push: 1,
            },
            width: 3,
        });
    }
    if ctx.profile == WidenProfile::Wide
        && ctx.pool.is_some_and(|p| p.is_absent_optional_dep_class(class))
    {
        return Ok(Decoded {
            insn: Insn::AbsentOptionalDepTrap {
                owner: class.to_string(),
                member: "<new>".to_string(),
                pops: 0,
                push_slots: 1,
                elem_pops: 0,
                elem_push: 1,
            },
            width: 3,
        });
    }
    if !arena_constructible(class, None) {
        if let Some(pool) = ctx.pool {
            if pool.get(class).is_some() {
                return Ok(Decoded {
                    insn: Insn::NewPoolObject {
                        class: class.to_string(),
                    },
                    width: 3,
                });
            }
        }
        return Err(verr(VmError::UnsupportedAllocation {
            offset: at,
            class: class.to_string(),
        }));
    }
    Ok(Decoded {
        insn: Insn::NewObject {
            class: class.to_string(),
        },
        width: 3,
    })
}

/// Decode `invokespecial`. Accepts:
/// 1. `java/lang/Object.<init>()V` and `java/lang/Record.<init>()V` (the
///    provably pure root super-constructor calls present at the head of nearly
///    every Java class/record constructor), and
/// 2. `<init>` on an arena value object whose exact constructor the loaded
///    shim surface declares.
///
/// Private methods, arbitrary `super` calls with unknown side effects, and
/// interface `invokespecial` calls remain rejected.
pub(super) fn decode_invoke_special(ctx: &DecodeCtx<'_>, at: usize, index: u16) -> DResult<Decoded> {
    let (class, name, descriptor) = ctx.cp.method_ref(index)?;
    if is_forbidden_class(class) && !is_pure_in_memory_io_class(class) {
        return Err(verr(VmError::ForbiddenHostClass {
            offset: at,
            class: class.to_string(),
        }));
    }
    if ctx.profile == WidenProfile::Wide && is_client_or_datagen_trap_class(class) {
        if let Some(parsed) = parse_method_descriptor(descriptor) {
            let pops = 1 + parsed.params.iter().map(|t| t.slot_width()).sum::<usize>();
            let push_slots = parsed.result.map_or(0, WideType::slot_width);
            let elem_pops = 1 + parsed.params.len();
            let elem_push = usize::from(parsed.result.is_some());
            return Ok(Decoded {
                insn: Insn::ClientOnlyTrap {
                    owner: class.to_string(),
                    member: format!("{name}{descriptor}"),
                    pops,
                    push_slots,
                    elem_pops,
                    elem_push,
                },
                width: 3,
            });
        }
    }
    if ctx.profile == WidenProfile::Wide
        && ctx.pool.is_some_and(|p| p.is_absent_optional_dep_class(class))
    {
        if let Some(parsed) = parse_method_descriptor(descriptor) {
            let pops = 1 + parsed.params.iter().map(|t| t.slot_width()).sum::<usize>();
            let push_slots = parsed.result.map_or(0, WideType::slot_width);
            let elem_pops = 1 + parsed.params.len();
            let elem_push = usize::from(parsed.result.is_some());
            return Ok(Decoded {
                insn: Insn::AbsentOptionalDepTrap {
                    owner: class.to_string(),
                    member: format!("{name}{descriptor}"),
                    pops,
                    push_slots,
                    elem_pops,
                    elem_push,
                },
                width: 3,
            });
        }
    }
    if name != "<init>" {
        if let Some(pool) = ctx.pool {
            if let Some(resolved_owner) = pool.resolve_method_owner(class, name, descriptor) {
                let parsed = parse_method_descriptor(descriptor).ok_or_else(|| {
                    verr(VmError::BadConstantKind {
                        offset: at,
                        ctx: "pool invokespecial descriptor",
                    })
                })?;
                return Ok(Decoded {
                    insn: Insn::InvokePoolMethod {
                        kind: PoolCallKind::Special,
                        owner: resolved_owner,
                        name: name.to_string(),
                        descriptor: descriptor.to_string(),
                        params: parsed.params,
                        result: parsed.result,
                    },
                    width: 3,
                });
            }
        }
        return Err(verr(VmError::UnknownHostCall {
            offset: at,
            class: class.to_string(),
            method: name.to_string(),
            descriptor: descriptor.to_string(),
        }));
    }
    if matches!(
        class,
        "java/lang/Object"
            | "java/lang/Record"
            | "java/util/AbstractCollection"
            | "java/util/AbstractList"
            | "java/util/AbstractSequentialList"
            | "java/util/AbstractSet"
            | "java/util/AbstractMap"
            | "java/util/AbstractQueue"
    ) && descriptor == "()V"
    {
        return Ok(Decoded {
            insn: Insn::InvokeSuperInit,
            width: 3,
        });
    }
    if class == "java/lang/Enum" && descriptor == "(Ljava/lang/String;I)V" {
        return Ok(Decoded {
            insn: Insn::InvokeEnumInit,
            width: 3,
        });
    }
    if class == "kotlin/jvm/internal/Lambda" && descriptor == "(I)V" {
        return Ok(Decoded {
            insn: Insn::PureJdkCall(PureJdkOp::KotlinLambdaSuperInit),
            width: 3,
        });
    }
    if !arena_constructible(class, Some(descriptor)) {
        if let Some(pool) = ctx.pool {
            if let Some(resolved_owner) = pool.resolve_method_owner(class, name, descriptor) {
                let parsed = parse_method_descriptor(descriptor).ok_or_else(|| {
                    verr(VmError::BadConstantKind {
                        offset: at,
                        ctx: "pool constructor descriptor",
                    })
                })?;
                return Ok(Decoded {
                    insn: Insn::InvokePoolMethod {
                        kind: PoolCallKind::Special,
                        owner: resolved_owner,
                        name: name.to_string(),
                        descriptor: descriptor.to_string(),
                        params: parsed.params,
                        result: parsed.result,
                    },
                    width: 3,
                });
            }
        }
        return Err(verr(VmError::UnsupportedAllocation {
            offset: at,
            class: class.to_string(),
        }));
    }
    let parsed = parse_method_descriptor(descriptor).ok_or_else(|| {
        verr(VmError::BadConstantKind {
            offset: at,
            ctx: "constructor descriptor",
        })
    })?;
    Ok(Decoded {
        insn: Insn::InvokeInit {
            class: class.to_string(),
            descriptor: descriptor.to_string(),
            params: parsed.params,
        },
        width: 3,
    })
}

/// Decode `checkcast` (`0xC0`) or `instanceof` (`0xC1`).
pub(super) fn decode_type_check(
    ctx: &DecodeCtx<'_>,
    at: usize,
    index: u16,
    is_instanceof: bool,
) -> DResult<Decoded> {
    let target = ctx.cp.class_name(index, "checkcast/instanceof class")?;
    if let Some(base) = strip_array_base_class(target) {
        if is_forbidden_class(base) && !is_safe_type_check_target(base) {
            return Err(verr(VmError::ForbiddenHostClass {
                offset: at,
                class: target.to_string(),
            }));
        }
    }
    Ok(Decoded {
        insn: if is_instanceof {
            Insn::InstanceOf {
                target: target.to_string(),
            }
        } else {
            Insn::CheckCast {
                target: target.to_string(),
            }
        },
        width: 3,
    })
}

/// Decode one `ldc`/`ldc_w` constant. Widened mode additionally allows
/// non-forbidden `CONSTANT_Class` literals as non-reflective `ClassToken`s.
pub(super) fn decode_ldc(cp: &ConstantPool, wide: bool, at: usize, index: u16) -> DResult<Insn> {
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
pub(super) fn cp_ldc2(cp: &ConstantPool, at: usize, index: u16) -> DResult<Ldc2Const> {
    match cp.entry(index, "ldc2_w constant")? {
        CpEntry::Long(v) => Ok(Ldc2Const::Long(*v)),
        CpEntry::Double(v) => Ok(Ldc2Const::Double(*v)),
        _ => Err(verr(VmError::BadConstantKind {
            offset: at,
            ctx: "ldc2_w (only long/double constants load)",
        })),
    }
}
