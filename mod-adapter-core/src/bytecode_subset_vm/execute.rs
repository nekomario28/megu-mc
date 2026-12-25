// SPDX-License-Identifier: LGPL-3.0-or-later
//! Interpreter entry points for both profiles, and the runtime-class resolution they share
//! (shim surfaces, arena constructibles, and the JDK hierarchy).

use super::*;

// ---------------------------------------------------------------------------
// Execution
// ---------------------------------------------------------------------------

/// The result of one bounded method execution.
#[derive(Clone, Debug, PartialEq)]
pub struct VmResult {
    /// `Some` for `ireturn`/`freturn`, `None` for `return`.
    pub return_value: Option<VmValue>,
    /// Instructions executed before the method returned (or the fuel
    /// counter reached when [`VmError::OutOfFuel`] was raised).
    pub instructions_executed: u32,
}

/// Run a [`VerifiedMethod`] on the bounded stack VM.
///
/// `args` seed local slots `0..args.len()` — for an event hook, pass
/// `[VmValue::Ref(event_handle)]` so `aload_0` picks the event up.
/// `fuel` is a strict instruction budget ([`DEFAULT_FUEL`] is the normal
/// value): every executed instruction costs one, and the `fuel`th-plus-
/// one instruction fails with [`VmError::OutOfFuel`], so `goto 0` burns
/// exactly `fuel` steps and stops. Integer arithmetic wraps exactly like
/// the JVM (`wrapping_*`); `idiv`/`irem` by zero are
/// [`VmError::ArithmeticDivByZero`], never a panic; `f2i` saturates like
/// Java; `fcmpl`/`fcmpg` implement the JVMS NaN polarity (`fcmpl` pushes
/// `-1`, `fcmpg` pushes `1`). Host calls go through `host` and only
/// through `host`, with argument and result kinds checked against the
/// resolved [`HostCallKind`] signature.
pub fn execute_verified_method(
    method: &VerifiedMethod,
    args: &[VmValue],
    host: &mut dyn SubsetVmHost,
    fuel: u32,
) -> Result<VmResult, VmError> {
    let mut locals: Vec<Option<VmValue>> = vec![None; method.max_locals];
    for (i, arg) in args.iter().enumerate() {
        let slot = locals
            .get_mut(i)
            .ok_or(VmError::LocalIndexOutOfBounds { index: i })?;
        *slot = Some(arg.clone());
    }
    let mut stack: Vec<VmValue> = Vec::with_capacity(method.max_stack.min(16));
    let mut pc = 0usize;
    let mut executed = 0u32;

    macro_rules! pop {
        () => {
            stack.pop().ok_or(VmError::StackUnderflow)?
        };
    }
    macro_rules! pop_int {
        () => {
            match pop!() {
                VmValue::Int(v) => v,
                _ => return Err(VmError::TypeMismatch("expected Int operand")),
            }
        };
    }
    macro_rules! pop_float {
        () => {
            match pop!() {
                VmValue::Float(v) => v,
                _ => return Err(VmError::TypeMismatch("expected Float operand")),
            }
        };
    }
    macro_rules! push {
        ($v:expr) => {{
            stack.push($v);
            if stack.len() > method.max_stack {
                return Err(VmError::VerifyStackOverflow { offset: 0 });
            }
        }};
    }
    macro_rules! load {
        ($slot:expr) => {
            match locals.get($slot) {
                Some(Some(v)) => v.clone(),
                Some(None) => return Err(VmError::TypeMismatch("uninitialized local")),
                None => return Err(VmError::LocalIndexOutOfBounds { index: $slot }),
            }
        };
    }
    macro_rules! store {
        ($slot:expr, $v:expr) => {
            match locals.get_mut($slot) {
                Some(cell) => *cell = Some($v),
                None => return Err(VmError::LocalIndexOutOfBounds { index: $slot }),
            }
        };
    }

    loop {
        if executed >= fuel {
            return Err(VmError::OutOfFuel);
        }
        let insn = method
            .insns
            .get(pc)
            .ok_or(VmError::Malformed("pc out of bounds"))?;
        executed += 1;
        let mut next = pc + 1;
        match insn {
            Insn::Nop => {}
            Insn::IConst(v) => push!(VmValue::Int(*v)),
            Insn::FConst(v) => push!(VmValue::Float(*v)),
            Insn::Ldc(c) => push!(match c {
                LdcConst::Int(v) => VmValue::Int(*v),
                LdcConst::Float(v) => VmValue::Float(*v),
                LdcConst::Str(s) => VmValue::Str(s.clone()),
            }),
            Insn::ILoad(slot) => {
                let v = load!(*slot);
                if v.ty() != VmType::Int {
                    return Err(VmError::TypeMismatch("iload on non-Int local"));
                }
                push!(v);
            }
            Insn::FLoad(slot) => {
                let v = load!(*slot);
                if v.ty() != VmType::Float {
                    return Err(VmError::TypeMismatch("fload on non-Float local"));
                }
                push!(v);
            }
            Insn::ALoad(slot) => {
                let v = load!(*slot);
                if !v.is_ref_kind() {
                    return Err(VmError::TypeMismatch("aload on non-reference local"));
                }
                push!(v);
            }
            Insn::IStore(slot) => {
                let v = pop!();
                if v.ty() != VmType::Int {
                    return Err(VmError::TypeMismatch("istore of non-Int value"));
                }
                store!(*slot, v);
            }
            Insn::FStore(slot) => {
                let v = pop!();
                if v.ty() != VmType::Float {
                    return Err(VmError::TypeMismatch("fstore of non-Float value"));
                }
                store!(*slot, v);
            }
            Insn::AStore(slot) => {
                let v = pop!();
                if !v.is_ref_kind() {
                    return Err(VmError::TypeMismatch("astore of non-reference value"));
                }
                store!(*slot, v);
            }
            Insn::Pop => {
                pop!();
            }
            Insn::Dup => {
                let v = stack.last().ok_or(VmError::StackUnderflow)?.clone();
                push!(v);
            }
            Insn::Swap => {
                if stack.len() < 2 {
                    return Err(VmError::StackUnderflow);
                }
                let n = stack.len();
                stack.swap(n - 1, n - 2);
            }
            Insn::IAdd => {
                let b = pop_int!();
                let a = pop_int!();
                push!(VmValue::Int(a.wrapping_add(b)));
            }
            Insn::ISub => {
                let b = pop_int!();
                let a = pop_int!();
                push!(VmValue::Int(a.wrapping_sub(b)));
            }
            Insn::IMul => {
                let b = pop_int!();
                let a = pop_int!();
                push!(VmValue::Int(a.wrapping_mul(b)));
            }
            Insn::IDiv => {
                let b = pop_int!();
                let a = pop_int!();
                if b == 0 {
                    return Err(VmError::ArithmeticDivByZero);
                }
                push!(VmValue::Int(a.wrapping_div(b)));
            }
            Insn::IRem => {
                let b = pop_int!();
                let a = pop_int!();
                if b == 0 {
                    return Err(VmError::ArithmeticDivByZero);
                }
                push!(VmValue::Int(a.wrapping_rem(b)));
            }
            Insn::INeg => {
                let a = pop_int!();
                push!(VmValue::Int(a.wrapping_neg()));
            }
            Insn::IInc { slot, delta } => {
                let cell = locals
                    .get_mut(*slot)
                    .ok_or(VmError::LocalIndexOutOfBounds { index: *slot })?;
                match cell {
                    Some(VmValue::Int(v)) => *v = v.wrapping_add(*delta),
                    _ => return Err(VmError::TypeMismatch("iinc on non-Int local")),
                }
            }
            Insn::FAdd => {
                let b = pop_float!();
                let a = pop_float!();
                push!(VmValue::Float(a + b));
            }
            Insn::FSub => {
                let b = pop_float!();
                let a = pop_float!();
                push!(VmValue::Float(a - b));
            }
            Insn::FMul => {
                let b = pop_float!();
                let a = pop_float!();
                push!(VmValue::Float(a * b));
            }
            Insn::FDiv => {
                let b = pop_float!();
                let a = pop_float!();
                push!(VmValue::Float(a / b));
            }
            Insn::FNeg => {
                let a = pop_float!();
                push!(VmValue::Float(-a));
            }
            Insn::I2F => {
                let a = pop_int!();
                push!(VmValue::Float(a as f32));
            }
            Insn::F2I => {
                let a = pop_float!();
                // JVMS f2i: NaN → 0, saturates to i32 range — the same
                // semantics as Rust's `as` float→int conversion.
                push!(VmValue::Int(a as i32));
            }
            Insn::FCmpL | Insn::FCmpG => {
                let b = pop_float!();
                let a = pop_float!();
                let v = if a.is_nan() || b.is_nan() {
                    if matches!(insn, Insn::FCmpL) {
                        -1
                    } else {
                        1
                    }
                } else if a < b {
                    -1
                } else if a > b {
                    1
                } else {
                    0
                };
                push!(VmValue::Int(v));
            }
            Insn::If { op, target } => {
                let a = pop_int!();
                let taken = match op {
                    CmpOp::Eq => a == 0,
                    CmpOp::Ne => a != 0,
                    CmpOp::Lt => a < 0,
                    CmpOp::Ge => a >= 0,
                    CmpOp::Gt => a > 0,
                    CmpOp::Le => a <= 0,
                };
                if taken {
                    next = *target;
                }
            }
            Insn::IfICmp { op, target } => {
                let b = pop_int!();
                let a = pop_int!();
                let taken = match op {
                    CmpOp::Eq => a == b,
                    CmpOp::Ne => a != b,
                    CmpOp::Lt => a < b,
                    CmpOp::Ge => a >= b,
                    CmpOp::Gt => a > b,
                    CmpOp::Le => a <= b,
                };
                if taken {
                    next = *target;
                }
            }
            Insn::Goto { target } => next = *target,
            Insn::Invoke(kind) => {
                let sig = kind.signature();
                let nargs = sig.params.len() + usize::from(sig.receiver.is_some());
                if stack.len() < nargs {
                    return Err(VmError::StackUnderflow);
                }
                let call_args: Vec<VmValue> = stack.split_off(stack.len() - nargs);
                for (i, expected) in sig.params.iter().enumerate().rev() {
                    let arg = &call_args[i + usize::from(sig.receiver.is_some())];
                    if arg.ty() != *expected {
                        return Err(VmError::TypeMismatch("host call argument kind"));
                    }
                }
                if let Some(expected) = sig.receiver {
                    if call_args[0].ty() != expected {
                        return Err(VmError::TypeMismatch("host call receiver kind"));
                    }
                }
                let result = host.call(*kind, &call_args)?;
                match (sig.result, result) {
                    (Some(expected), Some(v)) if v.ty() == expected => push!(v),
                    (Some(_), Some(_)) => {
                        return Err(VmError::HostError(
                            "host returned a value of the wrong kind".into(),
                        ))
                    }
                    (Some(_), None) => {
                        return Err(VmError::HostError(
                            "host returned no value for a call that needs one".into(),
                        ))
                    }
                    (None, Some(_)) => {
                        return Err(VmError::HostError(
                            "host returned a value for a void call".into(),
                        ))
                    }
                    (None, None) => {}
                }
            }
            Insn::Return => {
                return Ok(VmResult {
                    return_value: None,
                    instructions_executed: executed,
                });
            }
            Insn::IReturn => {
                let v = pop!();
                if v.ty() != VmType::Int {
                    return Err(VmError::TypeMismatch("ireturn of non-Int value"));
                }
                return Ok(VmResult {
                    return_value: Some(v),
                    instructions_executed: executed,
                });
            }
            Insn::FReturn => {
                let v = pop!();
                if v.ty() != VmType::Float {
                    return Err(VmError::TypeMismatch("freturn of non-Float value"));
                }
                return Ok(VmResult {
                    return_value: Some(v),
                    instructions_executed: executed,
                });
            }
            // Every instruction the widened profile adds is rejected here
            // rather than reinterpreted: a `VerifiedMethod` produced by
            // `verify_wide_method` must be run on the widened executor, and
            // guessing a category-1 meaning would be a silent miscompile.
            Insn::Ldc2(_)
            | Insn::AConstNull
            | Insn::LLoad(_)
            | Insn::DLoad(_)
            | Insn::LStore(_)
            | Insn::DStore(_)
            | Insn::Pop2
            | Insn::Dup2
            | Insn::LAdd
            | Insn::LSub
            | Insn::LMul
            | Insn::LDiv
            | Insn::LRem
            | Insn::LNeg
            | Insn::LShl
            | Insn::LShr
            | Insn::LUShr
            | Insn::LAnd
            | Insn::LOr
            | Insn::LXor
            | Insn::DAdd
            | Insn::DSub
            | Insn::DMul
            | Insn::DDiv
            | Insn::DRem
            | Insn::DNeg
            | Insn::I2L
            | Insn::I2D
            | Insn::L2I
            | Insn::L2F
            | Insn::L2D
            | Insn::F2L
            | Insn::F2D
            | Insn::D2I
            | Insn::D2L
            | Insn::D2F
            | Insn::LCmp
            | Insn::DCmpL
            | Insn::DCmpG
            | Insn::IfACmp { .. }
            | Insn::IfNull { .. }
            | Insn::TableSwitch { .. }
            | Insn::LookupSwitch { .. }
            | Insn::GetField(_)
            | Insn::PutField(_)
            | Insn::GetStatic(_)
            | Insn::PutStatic(_)
            | Insn::InvokeMod(_)
            | Insn::LReturn
            | Insn::DReturn
            | Insn::AReturn
            // Bitwise/shift/narrowing, `frem`, the `dup*_x*` shuffles, and
            // every arena form (allocation, constructor records, arrays).
            | Insn::IShl
            | Insn::IShr
            | Insn::IUShr
            | Insn::IAnd
            | Insn::IOr
            | Insn::IXor
            | Insn::FRem
            | Insn::I2B
            | Insn::I2C
            | Insn::I2S
            | Insn::DupX1
            | Insn::DupX2
            | Insn::Dup2X1
            | Insn::Dup2X2
            | Insn::NewObject { .. }
            | Insn::InvokeInit { .. }
            | Insn::InvokeSuperInit
            | Insn::InvokeEnumInit
            | Insn::AThrow
            | Insn::NewArray { .. }
            | Insn::CheckCast { .. }
            | Insn::InstanceOf { .. }
            | Insn::StringConcat { .. }
            | Insn::RecordObjectMethod { .. }
            | Insn::MakeLambda { .. }
            | Insn::InvokeSam { .. }
            | Insn::PureJdkCall(_)
            | Insn::LdcClass(_)
            | Insn::PureConst(_)
            | Insn::ReadVec3Coord(_)
            | Insn::ReadAabbCoord(_)
            | Insn::ReadSurfaceField { .. }
            | Insn::WriteSurfaceField { .. }
            | Insn::GetSurfaceStatic { .. }
            | Insn::ArrayLength
            | Insn::ArrayLoad(_)
            | Insn::ArrayStore(_)
            | Insn::MonitorEnter
            | Insn::MonitorExit
            | Insn::MultiANewArray { .. }
            | Insn::SwitchBootstrap { .. }
            | Insn::ArrayClone
            | Insn::ClientOnlyTrap { .. }
            | Insn::Tier3CallTrap { .. }
            | Insn::AbsentOptionalDepTrap { .. }
            | Insn::PopGoto { .. }
            | Insn::PopN(_)
            | Insn::NewPoolObject { .. }
            | Insn::GetPoolField { .. }
            | Insn::PutPoolField { .. }
            | Insn::GetPoolStatic { .. }
            | Insn::PutPoolStatic { .. }
            | Insn::InvokePoolMethod { .. } => {
                return Err(VmError::TypeMismatch(
                    "widened-only instruction requires execute_verified_wide_method",
                ))
            }
        }
        pc = next;
    }
}

// ---------------------------------------------------------------------------
// Widened execution
// ---------------------------------------------------------------------------

/// The result of one widened bounded method execution.
#[derive(Clone, Debug, PartialEq)]
pub struct WideVmResult {
    /// `Some` for the value-returning `*return` forms, `None` for `return`.
    pub return_value: Option<WideValue>,
    /// Instructions executed before the method returned (or the fuel
    /// counter reached when [`VmError::OutOfFuel`] was raised).
    pub instructions_executed: u32,
    /// The hook-local arena this execution allocated from.
    ///
    /// Every `new`/`newarray`/`anewarray` this execution performed is here as
    /// an authoritative record — the class plus the exact `<init>` arguments
    /// for an object, the element kind and contents for an array. Handles stay
    /// valid for the lifetime of this result and nowhere else, so a host can
    /// project a value object onto its own representation without the VM ever
    /// guessing a vanilla field layout.
    pub arena: HookArena,
}

/// Run a [`VerifiedMethod`] produced by [`verify_wide_method`] on the
/// category-1/2 interpreter.
///
/// Semantics are the JVMS §6.5 ones, exactly: `long`/`double` locals and
/// operands occupy two JVMS slots (`lload`/`dload` read slots `i` and
/// `i+1`, and the high half stays unreadable — reading it is an
/// uninitialized-local error, never a fabricated value), integer
/// arithmetic wraps (`ladd`/`lsub`/`lmul`/`lneg`, and `i64::MIN / -1`
/// wraps back to `i64::MIN`), divide/remainder by zero is
/// [`VmError::ArithmeticDivByZero`], `lshl`/`lshr` mask the shift
/// distance to six bits, `l2i` truncates to the low 32 bits, `f2l`/`d2i`/
/// `d2l`/`f2i` saturate and map NaN to zero, `lcmp` pushes
/// `-1`/`0`/`1`, and `dcmpl`/`dcmpg` implement the JVMS NaN polarity.
///
/// `args` seed consecutive JVMS local slots (`WideValue::Long`/
/// `WideValue::Double` occupy two, JVMS §2.6.1), so a `(JI)J` method takes
/// `[WideValue::Long(..), WideValue::Int(..)]` and reads the int from slot
/// 2. `tableswitch`/`lookupswitch` dispatch on the popped key with the
/// verified default target; `getfield`/`putfield`/`getstatic`/
/// `putstatic` reach only mod-owned fields through
/// [`WideSubsetVmHost::get_mod_field_wide`]/[`WideSubsetVmHost::set_mod_field_wide`];
/// allowlisted host calls reach the outside world only through the host
/// bridge, with argument and result kinds re-checked here.
pub fn execute_verified_wide_method(
    method: &VerifiedMethod,
    args: &[WideValue],
    host: &mut dyn WideSubsetVmHost,
    fuel: u32,
) -> Result<WideVmResult, VmError> {
    let mut executed = 0u32;
    let mut arena = HookArena::new();
    arena.active_closure = method.pool_closure.clone();
    let return_value = execute_verified_wide_inner(
        method,
        args,
        host,
        fuel,
        &mut executed,
        &mut arena,
        0,
    )?;
    Ok(WideVmResult {
        return_value,
        instructions_executed: executed,
        arena,
    })
}

pub(super) fn resolve_runtime_class<'a>(
    value: &WideValue,
    arena: &'a HookArena,
    host: &'a dyn WideSubsetVmHost,
) -> Option<Cow<'a, str>> {
    match value {
        WideValue::Str(_) => Some(Cow::Borrowed("java/lang/String")),
        WideValue::Ref(0) => None,
        WideValue::Ref(handle) if is_arena_handle(*handle) => {
            arena.get(*handle).map(ArenaPayload::runtime_class)
        }
        WideValue::Ref(handle) => host.ref_class(*handle).map(Cow::Borrowed),
        _ => None,
    }
}
