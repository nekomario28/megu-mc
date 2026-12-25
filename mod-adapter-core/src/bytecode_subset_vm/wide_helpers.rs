// SPDX-License-Identifier: LGPL-3.0-or-later
//! Widened interpreter support: arena byte buffers, multi-dimensional array allocation,
//! switch-bootstrap evaluation, operand-stack slot accounting, `dup_x` shuffles, and the
//! arena-escape rejection every host call goes through.

use super::*;

pub(super) fn byte_buf_is_be(arena: &HookArena, handle: u32) -> Result<bool, VmError> {
    match arena.get(handle) {
        Some(ArenaPayload::ByteBuf { big_endian, .. }) => Ok(*big_endian),
        _ => Err(VmError::TypeMismatch("expected ByteBuffer/OutputStream")),
    }
}

pub(super) fn write_bytes_to_arena_buf(
    arena: &mut HookArena,
    handle: u32,
    data: &[u8],
    fixed_buf: bool,
) -> Result<(), VmError> {
    match arena.get_mut(handle) {
        Some(ArenaPayload::ByteBuf {
            bytes,
            reader_idx,
            writer_idx,
            ..
        }) => {
            if fixed_buf {
                if *reader_idx + data.len() > *writer_idx || *reader_idx + data.len() > bytes.len() {
                    return Err(VmError::ArenaExhausted("ByteBuffer overflow"));
                }
                bytes[*reader_idx..*reader_idx + data.len()].copy_from_slice(data);
                *reader_idx += data.len();
            } else {
                if bytes.len() + data.len() > MAX_STRING_LEN {
                    return Err(VmError::ArenaExhausted("ByteArrayOutputStream cap"));
                }
                bytes.extend_from_slice(data);
                *writer_idx = bytes.len();
            }
            Ok(())
        }
        _ => Err(VmError::TypeMismatch("expected ByteBuffer/OutputStream")),
    }
}

pub(super) fn alloc_multidim_array(
    arena: &mut HookArena,
    descriptor: &str,
    counts: &[usize],
) -> Result<u32, VmError> {
    let count = counts[0];
    if count > MAX_ARENA_ARRAY_LEN {
        return Err(VmError::ArenaExhausted("multianewarray element cap"));
    }
    let inner = descriptor.strip_prefix('[').unwrap_or("Ljava/lang/Object;");
    if counts.len() == 1 {
        let (kind, elem_cls) = match inner {
            "Z" => (ArrayKind::Boolean, None),
            "B" => (ArrayKind::Byte, None),
            "C" => (ArrayKind::Char, None),
            "S" => (ArrayKind::Short, None),
            "I" => (ArrayKind::Int, None),
            "J" => (ArrayKind::Long, None),
            "F" => (ArrayKind::Float, None),
            "D" => (ArrayKind::Double, None),
            other => {
                let cls = other
                    .strip_prefix('L')
                    .and_then(|s| s.strip_suffix(';'))
                    .unwrap_or(other);
                (ArrayKind::Ref, Some(cls.to_string()))
            }
        };
        return arena.alloc_array(kind, elem_cls, count);
    }
    let mut elements = Vec::with_capacity(count);
    for _ in 0..count {
        let sub = alloc_multidim_array(arena, inner, &counts[1..])?;
        elements.push(WideValue::Ref(sub));
    }
    let elem_cls = inner
        .strip_prefix('L')
        .and_then(|s| s.strip_suffix(';'))
        .unwrap_or(inner)
        .to_string();
    arena.alloc(ArenaPayload::Array {
        kind: ArrayKind::Ref,
        element_class: Some(elem_cls),
        elements,
    })
}

pub(super) fn eval_switch_bootstrap(
    is_enum: bool,
    labels: &[SwitchBootstrapLabel],
    selector: &WideValue,
    restart_idx: i32,
    extra: (&str, Option<&str>),
    arena: &HookArena,
    host: &dyn WideSubsetVmHost,
) -> Result<i32, VmError> {
    if matches!(selector, WideValue::Ref(0)) {
        return Ok(-1);
    }
    if restart_idx < 0 {
        return Err(VmError::TypeMismatch("SwitchBootstraps negative restartIndex"));
    }
    let start = restart_idx as usize;
    let actual_cls = resolve_runtime_class(selector, arena, host);
    for (idx, label) in labels.iter().enumerate().skip(start) {
        let matched = match label {
            SwitchBootstrapLabel::Class(target) => actual_cls
                .as_deref()
                .is_some_and(|a| is_assignable_in_arena(a, target, Some(extra), arena)),
            SwitchBootstrapLabel::Int(expected) => match selector {
                WideValue::Int(v) => v == expected,
                WideValue::Ref(h) => matches!(
                    arena.get(*h),
                    Some(ArenaPayload::Boxed { value: WideValue::Int(v), .. }) if v == expected
                ),
                _ => false,
            },
            SwitchBootstrapLabel::Str(expected) => {
                if is_enum {
                    match selector {
                        WideValue::Ref(h) => matches!(
                            arena.get(*h),
                            Some(ArenaPayload::EnumInstance { name, .. }) if name == expected
                        ),
                        WideValue::Str(s) => s == expected,
                        _ => false,
                    }
                } else {
                    matches!(selector, WideValue::Str(s) if s == expected)
                }
            }
        };
        if matched {
            return Ok(idx as i32);
        }
    }
    Ok(labels.len() as i32)
}

pub(super) fn execute_verified_wide_inner(
    method: &VerifiedMethod,
    args: &[WideValue],
    host: &mut dyn WideSubsetVmHost,
    fuel: u32,
    executed: &mut u32,
    arena: &mut HookArena,
    depth: usize,
) -> Result<Option<WideValue>, VmError> {
    arena.call_stack.push(method.class_name.clone());
    let res = execute_verified_wide_body(method, args, host, fuel, executed, arena, depth);
    arena.call_stack.pop();
    res
}

/// Total JVMS slot width of one operand-stack slice.
pub(super) fn wide_value_slots(values: &[WideValue]) -> usize {
    values.iter().map(|value| value.ty().slot_width()).sum()
}

/// Start index of the topmost `slots` slots, or `None` when the stack does not
/// hold exactly that many slots at the top (which is what makes a
/// `dup*_x*` form selection sound without a full type inference).
pub(super) fn slot_group_start(stack: &[WideValue], slots: usize) -> Option<usize> {
    let mut total = 0usize;
    for (index, value) in stack.iter().enumerate().rev() {
        total += value.ty().slot_width();
        if total == slots {
            return Some(index);
        }
        if total > slots {
            return None;
        }
    }
    None
}

/// One `dup*_x*` shuffle (JVMS §6.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DupX {
    /// `dup_x1`: 1 duplicated slot, 1 slot beneath.
    X1,
    /// `dup_x2`: 1 duplicated slot, 1 category-2 or 2 category-1 beneath.
    X2,
    /// `dup2_x1`: 2 duplicated slots, 1 category-1 slot beneath.
    Dup2X1,
    /// `dup2_x2`: 2 duplicated slots, 1 category-2 or 2 category-1 beneath.
    Dup2X2,
}

/// Apply one shuffle to `stack`, selecting the JVMS form from slot widths.
///
/// `dup*_x*` are defined as "insert a copy of the top block B below the block
/// C directly beneath it", so the result is always `B, C, B`. Selecting B by
/// slot count (1 or 2) and C by kind (exactly one category-1 slot for the
/// `*_x1` forms, one category-2 *or* two category-1 slots for the `*_x2`
/// forms) reproduces all eleven JVMS forms without a type inference.
pub(super) fn dup_x(stack: &mut Vec<WideValue>, op: DupX) -> Result<(), VmError> {
    let dup_slots = match op {
        DupX::X1 | DupX::X2 => 1,
        DupX::Dup2X1 | DupX::Dup2X2 => 2,
    };
    let group = slot_group_start(stack, dup_slots).ok_or(VmError::StackUnderflow)?;
    if group == 0 {
        return Err(VmError::StackUnderflow);
    }
    let top: Vec<WideValue> = stack.split_off(group);
    let below = match op {
        DupX::X1 | DupX::Dup2X1 => {
            let last = stack.last().ok_or(VmError::StackUnderflow)?;
            if last.ty().slot_width() != 1 {
                return Err(VmError::TypeMismatch(
                    "dup_x1 below-value must be category 1",
                ));
            }
            let value = stack.pop().ok_or(VmError::StackUnderflow)?;
            vec![value]
        }
        DupX::X2 | DupX::Dup2X2 => {
            let last = stack.last().ok_or(VmError::StackUnderflow)?;
            if last.ty().slot_width() == 2 {
                let value = stack.pop().ok_or(VmError::StackUnderflow)?;
                vec![value]
            } else {
                if stack.len() < 2 {
                    return Err(VmError::StackUnderflow);
                }
                if stack[stack.len() - 2].ty().slot_width() != 1 {
                    return Err(VmError::TypeMismatch(
                        "dup_x2 below-values must be one category-2 or two category-1 values",
                    ));
                }
                let lower = stack.remove(stack.len() - 2);
                let upper = stack.pop().ok_or(VmError::StackUnderflow)?;
                vec![lower, upper]
            }
        }
    };
    stack.extend(top.iter().cloned());
    stack.extend(below);
    stack.extend(top);
    Ok(())
}

/// Refuse to hand a hook-local arena handle to a host call.
pub(super) fn reject_arena_escape(accepts: bool, args: &[WideValue], call: &str) -> Result<(), VmError> {
    if accepts {
        return Ok(());
    }
    if args
        .iter()
        .any(|value| matches!(value, WideValue::Ref(handle) if is_arena_handle(*handle)))
    {
        return Err(VmError::ArenaHandleEscaped(call.to_string()));
    }
    Ok(())
}

/// Read one array element, bounds-checked exactly as the JVMS requires
/// (`ArrayIndexOutOfBoundsException` becomes a hard VM error here).
pub(super) fn array_element(elements: &[WideValue], index: i32) -> Result<WideValue, VmError> {
    let slot = array_index(elements.len(), index)?;
    Ok(elements[slot].clone())
}

/// Bounds-check one array index against `length`.
pub(super) fn array_index(length: usize, index: i32) -> Result<usize, VmError> {
    if index < 0 || index as usize >= length {
        return Err(VmError::TypeMismatch("array index out of bounds"));
    }
    Ok(index as usize)
}

/// The opaque handle of a reference-shaped value: `0` is `null`.
pub(super) fn handle_of(value: &WideValue) -> u32 {
    match value {
        WideValue::Ref(handle) => *handle,
        // A string constant is a live reference; its handle is not
        // observable, so any non-zero marker will do for null tests.
        WideValue::Str(_) => 1,
        _ => 0,
    }
}
