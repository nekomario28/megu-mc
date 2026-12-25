// SPDX-License-Identifier: LGPL-3.0-or-later
//! The widened interpreter loop: one verified instruction at a time on a deterministic
//! category-1/category-2 value stack under a strict fuel cap. `invokespecial <init>` hands off
//! to [`wide_invoke_init`] so each file stays one focused unit.

use super::*;

pub(super) fn execute_verified_wide_body(
    method: &VerifiedMethod,
    args: &[WideValue],
    host: &mut dyn WideSubsetVmHost,
    fuel: u32,
    executed: &mut u32,
    arena: &mut HookArena,
    depth: usize,
) -> Result<Option<WideValue>, VmError> {
    let mut locals: Vec<Option<WideValue>> = vec![None; method.max_locals];
    // Arguments seed consecutive JVMS slots: a `long`/`double` parameter
    // occupies two (JVMS §2.6.1), so the next parameter starts two slots
    // later and the high half stays unreadable.
    let mut slot = 0usize;
    for arg in args {
        let cell = locals
            .get_mut(slot)
            .ok_or(VmError::LocalIndexOutOfBounds { index: slot })?;
        *cell = Some(arg.clone());
        slot += arg.ty().slot_width();
    }
    let mut stack: Vec<WideValue> = Vec::with_capacity(method.max_stack.min(16));
    let mut slots = 0usize;
    let mut pc = 0usize;
    let entry_monitor_depth = arena.monitor_total_depth();

    macro_rules! pop {
        () => {
            match stack.pop() {
                Some(value) => {
                    slots = slots.saturating_sub(value.ty().slot_width());
                    value
                }
                None => return Err(VmError::StackUnderflow),
            }
        };
    }
    macro_rules! pop_int {
        () => {
            match pop!() {
                WideValue::Int(v) => v,
                _ => return Err(VmError::TypeMismatch("expected Int operand")),
            }
        };
    }
    macro_rules! pop_long {
        () => {
            match pop!() {
                WideValue::Long(v) => v,
                _ => return Err(VmError::TypeMismatch("expected Long operand")),
            }
        };
    }
    macro_rules! pop_float {
        () => {
            match pop!() {
                WideValue::Float(v) => v,
                _ => return Err(VmError::TypeMismatch("expected Float operand")),
            }
        };
    }
    macro_rules! pop_double {
        () => {
            match pop!() {
                WideValue::Double(v) => v,
                _ => return Err(VmError::TypeMismatch("expected Double operand")),
            }
        };
    }
    macro_rules! pop_array_handle {
        () => {
            match pop!() {
                WideValue::Ref(handle) if is_arena_handle(handle) => handle,
                WideValue::Ref(0) => return Err(VmError::TypeMismatch("null array reference")),
                _ => {
                    return Err(VmError::TypeMismatch(
                        "array operand is not a hook-local arena handle",
                    ))
                }
            }
        };
    }
    macro_rules! push {
        ($v:expr) => {{
            let value = $v;
            slots += value.ty().slot_width();
            if slots > method.max_stack {
                return Err(VmError::VerifyStackOverflow { offset: 0 });
            }
            stack.push(value);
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
        if *executed >= fuel {
            return Err(VmError::OutOfFuel);
        }
        let insn = method
            .insns
            .get(pc)
            .ok_or(VmError::Malformed("pc out of bounds"))?;
        *executed += 1;
        let mut next = pc + 1;
        match insn {
            Insn::Nop => {}
            Insn::IConst(v) => push!(WideValue::Int(*v)),
            Insn::FConst(v) => push!(WideValue::Float(*v)),
            Insn::AConstNull => push!(WideValue::Ref(0)),
            Insn::Ldc(c) => push!(match c {
                LdcConst::Int(v) => WideValue::Int(*v),
                LdcConst::Float(v) => WideValue::Float(*v),
                LdcConst::Str(s) => WideValue::Str(s.clone()),
            }),
            Insn::Ldc2(c) => push!(match c {
                Ldc2Const::Long(v) => WideValue::Long(*v),
                Ldc2Const::Double(v) => WideValue::Double(*v),
            }),
            Insn::ILoad(slot) => {
                let v = load!(*slot);
                if v.ty() != WideType::Int {
                    return Err(VmError::TypeMismatch("iload on non-Int local"));
                }
                push!(v);
            }
            Insn::FLoad(slot) => {
                let v = load!(*slot);
                if v.ty() != WideType::Float {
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
            Insn::LLoad(slot) => {
                let v = load!(*slot);
                if v.ty() != WideType::Long {
                    return Err(VmError::TypeMismatch("lload on non-Long local"));
                }
                push!(v);
            }
            Insn::DLoad(slot) => {
                let v = load!(*slot);
                if v.ty() != WideType::Double {
                    return Err(VmError::TypeMismatch("dload on non-Double local"));
                }
                push!(v);
            }
            Insn::IStore(slot) => {
                let v = pop!();
                if v.ty() != WideType::Int {
                    return Err(VmError::TypeMismatch("istore of non-Int value"));
                }
                store!(*slot, v);
            }
            Insn::FStore(slot) => {
                let v = pop!();
                if v.ty() != WideType::Float {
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
            Insn::LStore(slot) => {
                let v = pop!();
                if v.ty() != WideType::Long {
                    return Err(VmError::TypeMismatch("lstore of non-Long value"));
                }
                store!(*slot, v);
            }
            Insn::DStore(slot) => {
                let v = pop!();
                if v.ty() != WideType::Double {
                    return Err(VmError::TypeMismatch("dstore of non-Double value"));
                }
                store!(*slot, v);
            }
            Insn::Pop => {
                pop!();
            }
            Insn::Pop2 => {
                let top = pop!();
                if top.ty().slot_width() == 1 {
                    let below = pop!();
                    if below.ty().slot_width() != 1 {
                        return Err(VmError::TypeMismatch("pop2 form 1 needs two category-1 values"));
                    }
                }
            }
            Insn::Dup => {
                let v = match stack.last() {
                    Some(v) => v.clone(),
                    None => return Err(VmError::StackUnderflow),
                };
                push!(v);
            }
            Insn::Dup2 => {
                let top = match stack.last() {
                    Some(v) => v.clone(),
                    None => return Err(VmError::StackUnderflow),
                };
                if top.ty().slot_width() == 2 {
                    push!(top);
                } else {
                    if stack.len() < 2 {
                        return Err(VmError::StackUnderflow);
                    }
                    let second = match stack.get(stack.len() - 2) {
                        Some(v) => v.clone(),
                        None => return Err(VmError::StackUnderflow),
                    };
                    if second.ty().slot_width() != 1 {
                        return Err(VmError::TypeMismatch(
                            "dup2 form 1 needs two category-1 values",
                        ));
                    }
                    push!(second);
                    push!(top);
                }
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
                push!(WideValue::Int(a.wrapping_add(b)));
            }
            Insn::ISub => {
                let b = pop_int!();
                let a = pop_int!();
                push!(WideValue::Int(a.wrapping_sub(b)));
            }
            Insn::IMul => {
                let b = pop_int!();
                let a = pop_int!();
                push!(WideValue::Int(a.wrapping_mul(b)));
            }
            Insn::IDiv => {
                let b = pop_int!();
                let a = pop_int!();
                if b == 0 {
                    return Err(VmError::ArithmeticDivByZero);
                }
                push!(WideValue::Int(a.wrapping_div(b)));
            }
            Insn::IRem => {
                let b = pop_int!();
                let a = pop_int!();
                if b == 0 {
                    return Err(VmError::ArithmeticDivByZero);
                }
                push!(WideValue::Int(a.wrapping_rem(b)));
            }
            Insn::INeg => {
                let a = pop_int!();
                push!(WideValue::Int(a.wrapping_neg()));
            }
            Insn::LAdd => {
                let b = pop_long!();
                let a = pop_long!();
                push!(WideValue::Long(a.wrapping_add(b)));
            }
            Insn::LSub => {
                let b = pop_long!();
                let a = pop_long!();
                push!(WideValue::Long(a.wrapping_sub(b)));
            }
            Insn::LMul => {
                let b = pop_long!();
                let a = pop_long!();
                push!(WideValue::Long(a.wrapping_mul(b)));
            }
            Insn::LDiv => {
                let b = pop_long!();
                let a = pop_long!();
                if b == 0 {
                    return Err(VmError::ArithmeticDivByZero);
                }
                push!(WideValue::Long(a.wrapping_div(b)));
            }
            Insn::LRem => {
                let b = pop_long!();
                let a = pop_long!();
                if b == 0 {
                    return Err(VmError::ArithmeticDivByZero);
                }
                push!(WideValue::Long(a.wrapping_rem(b)));
            }
            Insn::LNeg => {
                let a = pop_long!();
                push!(WideValue::Long(a.wrapping_neg()));
            }
            Insn::LShl => {
                let b = pop_int!();
                let a = pop_long!();
                push!(WideValue::Long(a.wrapping_shl(b as u32)));
            }
            Insn::LShr => {
                let b = pop_int!();
                let a = pop_long!();
                push!(WideValue::Long(a.wrapping_shr(b as u32)));
            }
            Insn::LUShr => {
                let b = pop_int!();
                let a = pop_long!();
                let shifted = (a as u64).wrapping_shr(b as u32);
                push!(WideValue::Long(shifted as i64));
            }
            Insn::LAnd => {
                let b = pop_long!();
                let a = pop_long!();
                push!(WideValue::Long(a & b));
            }
            Insn::LOr => {
                let b = pop_long!();
                let a = pop_long!();
                push!(WideValue::Long(a | b));
            }
            Insn::LXor => {
                let b = pop_long!();
                let a = pop_long!();
                push!(WideValue::Long(a ^ b));
            }
            Insn::IInc { slot, delta } => {
                let cell = locals
                    .get_mut(*slot)
                    .ok_or(VmError::LocalIndexOutOfBounds { index: *slot })?;
                match cell {
                    Some(WideValue::Int(v)) => *v = v.wrapping_add(*delta),
                    _ => return Err(VmError::TypeMismatch("iinc on non-Int local")),
                }
            }
            Insn::FAdd => {
                let b = pop_float!();
                let a = pop_float!();
                push!(WideValue::Float(a + b));
            }
            Insn::FSub => {
                let b = pop_float!();
                let a = pop_float!();
                push!(WideValue::Float(a - b));
            }
            Insn::FMul => {
                let b = pop_float!();
                let a = pop_float!();
                push!(WideValue::Float(a * b));
            }
            Insn::FDiv => {
                let b = pop_float!();
                let a = pop_float!();
                push!(WideValue::Float(a / b));
            }
            Insn::FNeg => {
                let a = pop_float!();
                push!(WideValue::Float(-a));
            }
            Insn::DAdd => {
                let b = pop_double!();
                let a = pop_double!();
                push!(WideValue::Double(a + b));
            }
            Insn::DSub => {
                let b = pop_double!();
                let a = pop_double!();
                push!(WideValue::Double(a - b));
            }
            Insn::DMul => {
                let b = pop_double!();
                let a = pop_double!();
                push!(WideValue::Double(a * b));
            }
            Insn::DDiv => {
                let b = pop_double!();
                let a = pop_double!();
                push!(WideValue::Double(a / b));
            }
            Insn::DRem => {
                let b = pop_double!();
                let a = pop_double!();
                // JVMS `drem` is the IEEE 754 remainder operation, which is
                // exactly Rust's `%` for floats (fmod): NaN for a zero
                // divisor and for any NaN operand.
                push!(WideValue::Double(a % b));
            }
            Insn::DNeg => {
                let a = pop_double!();
                push!(WideValue::Double(-a));
            }
            Insn::I2L => {
                let a = pop_int!();
                push!(WideValue::Long(i64::from(a)));
            }
            Insn::I2F => {
                let a = pop_int!();
                push!(WideValue::Float(a as f32));
            }
            Insn::I2D => {
                let a = pop_int!();
                push!(WideValue::Double(f64::from(a)));
            }
            Insn::L2I => {
                let a = pop_long!();
                push!(WideValue::Int(a as i32));
            }
            Insn::L2F => {
                let a = pop_long!();
                push!(WideValue::Float(a as f32));
            }
            Insn::L2D => {
                let a = pop_long!();
                push!(WideValue::Double(a as f64));
            }
            Insn::F2I => {
                let a = pop_float!();
                // JVMS f2i: NaN → 0, out-of-range saturates — `as` matches.
                push!(WideValue::Int(a as i32));
            }
            Insn::F2L => {
                let a = pop_float!();
                push!(WideValue::Long(a as i64));
            }
            Insn::F2D => {
                let a = pop_float!();
                push!(WideValue::Double(f64::from(a)));
            }
            Insn::D2I => {
                let a = pop_double!();
                push!(WideValue::Int(a as i32));
            }
            Insn::D2L => {
                let a = pop_double!();
                push!(WideValue::Long(a as i64));
            }
            Insn::D2F => {
                let a = pop_double!();
                push!(WideValue::Float(a as f32));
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
                push!(WideValue::Int(v));
            }
            Insn::DCmpL | Insn::DCmpG => {
                let b = pop_double!();
                let a = pop_double!();
                let v = if a.is_nan() || b.is_nan() {
                    if matches!(insn, Insn::DCmpL) {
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
                push!(WideValue::Int(v));
            }
            Insn::LCmp => {
                let b = pop_long!();
                let a = pop_long!();
                let v = if a < b {
                    -1
                } else if a > b {
                    1
                } else {
                    0
                };
                push!(WideValue::Int(v));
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
            Insn::IfACmp { op, target } => {
                let b = pop!();
                let a = pop!();
                if !a.is_ref_kind() || !b.is_ref_kind() {
                    return Err(VmError::TypeMismatch("if_acmp on non-reference operand"));
                }
                let (a_handle, b_handle) = (handle_of(&a), handle_of(&b));
                let (a_null, b_null) = (a_handle == 0, b_handle == 0);
                let equal = if a_null || b_null {
                    a_null && b_null
                } else {
                    match (&a, &b) {
                        (WideValue::Ref(x), WideValue::Ref(y)) => x == y,
                        (WideValue::Str(x), WideValue::Str(y)) => x == y,
                        // Mixed formats are distinct references unless both
                        // are the null handle.
                        _ => false,
                    }
                };
                let taken = match op {
                    CmpOp::Eq => equal,
                    _ => !equal,
                };
                if taken {
                    next = *target;
                }
            }
            Insn::IfNull { target, non_null } => {
                let a = pop!();
                if !a.is_ref_kind() {
                    return Err(VmError::TypeMismatch("ifnull on non-reference operand"));
                }
                let is_null = handle_of(&a) == 0 && !matches!(a, WideValue::Str(_));
                if is_null != *non_null {
                    next = *target;
                }
            }
            Insn::TableSwitch {
                min,
                targets,
                default,
            } => {
                let key = pop_int!();
                let index = i64::from(key) - i64::from(*min);
                next = if index >= 0 && (index as usize) < targets.len() {
                    targets[index as usize]
                } else {
                    *default
                };
            }
            Insn::LookupSwitch {
                keys,
                targets,
                default,
            } => {
                let key = pop_int!();
                next = match keys.binary_search(&key) {
                    Ok(position) => targets[position],
                    Err(_) => *default,
                };
            }
            Insn::GetField(field) => {
                let receiver = pop!();
                if !receiver.is_ref_kind() {
                    return Err(VmError::TypeMismatch("getfield on non-reference receiver"));
                }
                if let WideValue::Ref(h) = receiver {
                    if is_arena_handle(h) {
                        let val = match arena.get(h) {
                            Some(ArenaPayload::PoolObject { fields, .. }) => fields
                                .get(&field.name)
                                .cloned()
                                .unwrap_or_else(|| default_wide_value(field.value_type)),
                            _ => {
                                return Err(VmError::TypeMismatch(
                                    "getfield on non-PoolObject arena handle",
                                ))
                            }
                        };
                        push!(val);
                        pc = next;
                        continue;
                    }
                }
                let value = host.get_mod_field_wide(field)?;
                if value.ty() != field.value_type {
                    return Err(VmError::HostError(
                        "mod field read returned a value of the wrong kind".into(),
                    ));
                }
                push!(value);
            }
            Insn::PutField(field) => {
                let value = pop!();
                if value.ty() != field.value_type
                    && !(field.value_type == WideType::Str && matches!(value, WideValue::Ref(0)))
                {
                    return Err(VmError::TypeMismatch("putfield value kind"));
                }
                let receiver = pop!();
                if !receiver.is_ref_kind() {
                    return Err(VmError::TypeMismatch("putfield on non-reference receiver"));
                }
                if let WideValue::Ref(h) = receiver {
                    if is_arena_handle(h) {
                        match arena.get_mut(h) {
                            Some(ArenaPayload::PoolObject { fields, .. }) => {
                                if !fields.contains_key(&field.name) && fields.len() >= 64 {
                                    return Err(VmError::ArenaExhausted(
                                        "PoolObject field cap (64)",
                                    ));
                                }
                                fields.insert(field.name.clone(), value);
                            }
                            _ => {
                                return Err(VmError::TypeMismatch(
                                    "putfield on non-PoolObject arena handle",
                                ))
                            }
                        }
                        pc = next;
                        continue;
                    }
                }
                host.set_mod_field_wide(field, value)?;
            }
            Insn::GetStatic(field) => {
                if arena.active_closure.is_some() {
                    if let Some(val) = arena
                        .pool_statics
                        .get(&(field.class.clone(), field.name.clone()))
                        .cloned()
                    {
                        push!(val);
                        pc = next;
                        continue;
                    }
                }
                let value = host.get_mod_field_wide(field)?;
                if value.ty() != field.value_type {
                    return Err(VmError::HostError(
                        "mod field read returned a value of the wrong kind".into(),
                    ));
                }
                push!(value);
            }
            Insn::PutStatic(field) => {
                let value = pop!();
                if value.ty() != field.value_type
                    && !(field.value_type == WideType::Str && matches!(value, WideValue::Ref(0)))
                {
                    return Err(VmError::TypeMismatch("putstatic value kind"));
                }
                if arena.active_closure.is_some() {
                    let key = (field.class.clone(), field.name.clone());
                    if !arena.pool_statics.contains_key(&key) && arena.pool_statics.len() >= 128 {
                        return Err(VmError::ArenaExhausted("pool_statics cap (128)"));
                    }
                    arena.pool_statics.insert(key, value);
                } else {
                    host.set_mod_field_wide(field, value)?;
                }
            }
            Insn::NewPoolObject { class } => {
                let h = arena.alloc_pool_object(class)?;
                push!(WideValue::Ref(h));
            }
            Insn::GetPoolField { name, value_type } => {
                let receiver = pop!();
                let WideValue::Ref(h) = receiver else {
                    return Err(VmError::TypeMismatch("getfield on non-reference"));
                };
                if h == 0 || !is_arena_handle(h) {
                    return Err(VmError::TypeMismatch(
                        "pool getfield requires non-null arena PoolObject",
                    ));
                }
                let val = match arena.get(h) {
                    Some(ArenaPayload::PoolObject { fields, .. }) => fields
                        .get(name)
                        .cloned()
                        .unwrap_or_else(|| default_wide_value(*value_type)),
                    _ => return Err(VmError::TypeMismatch("pool getfield on non-PoolObject")),
                };
                push!(val);
            }
            Insn::PutPoolField {
                name,
                value_type: _,
            } => {
                let value = pop!();
                let receiver = pop!();
                let WideValue::Ref(h) = receiver else {
                    return Err(VmError::TypeMismatch("putfield on non-reference"));
                };
                if h == 0 || !is_arena_handle(h) {
                    return Err(VmError::TypeMismatch(
                        "pool putfield requires non-null arena PoolObject",
                    ));
                }
                match arena.get_mut(h) {
                    Some(ArenaPayload::PoolObject { fields, .. }) => {
                        if !fields.contains_key(name) && fields.len() >= 64 {
                            return Err(VmError::ArenaExhausted("PoolObject field cap (64)"));
                        }
                        fields.insert(name.clone(), value);
                    }
                    _ => return Err(VmError::TypeMismatch("pool putfield on non-PoolObject")),
                }
            }
            Insn::GetPoolStatic {
                owner,
                name,
                value_type,
            } => {
                let key = (owner.clone(), name.clone());
                let val = if let Some(v) = arena.pool_statics.get(&key) {
                    v.clone()
                } else if let Some(v) = arena
                    .active_closure
                    .as_ref()
                    .and_then(|c| c.frozen_statics.get(&key))
                {
                    v.clone()
                } else if arena
                    .active_closure
                    .as_ref()
                    .is_some_and(|c| c.tier3_clinit_owners.contains(owner))
                {
                    return Err(VmError::Tier3DispatchFallback {
                        class: owner.clone(),
                        method: format!("<clinit>:{name}"),
                        descriptor: String::new(),
                    });
                } else {
                    default_wide_value(*value_type)
                };
                push!(val);
            }
            Insn::PutPoolStatic {
                owner,
                name,
                value_type: _,
            } => {
                let value = pop!();
                let key = (owner.clone(), name.clone());
                if !arena.pool_statics.contains_key(&key) && arena.pool_statics.len() >= 128 {
                    return Err(VmError::ArenaExhausted("pool_statics cap (128)"));
                }
                arena.pool_statics.insert(key, value);
            }
            Insn::InvokePoolMethod {
                kind,
                owner,
                name,
                descriptor,
                params,
                result,
            } => {
                if depth + 1 > MAX_LAMBDA_CALL_DEPTH {
                    return Err(VmError::CallDepthExceeded {
                        depth: depth + 1,
                        max: MAX_LAMBDA_CALL_DEPTH,
                    });
                }
                let mut call_args = Vec::with_capacity(
                    params.len() + usize::from(*kind != PoolCallKind::Static),
                );
                for _ in 0..params.len() {
                    call_args.push(pop!());
                }
                if *kind != PoolCallKind::Static {
                    let recv = pop!();
                    if matches!(recv, WideValue::Ref(0)) || !recv.is_ref_kind() {
                        return Err(VmError::TypeMismatch("pool method invoke on null receiver"));
                    }
                    call_args.push(recv);
                }
                call_args.reverse();
                // Inherited SAM sub-interface or `@interface` annotation proxy dispatch.
                if *kind != PoolCallKind::Static {
                    if let WideValue::Ref(rh) = call_args[0] {
                        if is_arena_handle(rh) {
                            if matches!(arena.get(rh), Some(ArenaPayload::Lambda { .. })) {
                                let out_val = invoke_arena_lambda(
                                    &call_args[0],
                                    None,
                                    &call_args[1..],
                                    method,
                                    host,
                                    fuel,
                                    executed,
                                    arena,
                                    depth,
                                )?;
                                if let Some(expected_ty) = result {
                                    let v =
                                        out_val.unwrap_or_else(|| default_wide_value(*expected_ty));
                                    push!(v);
                                }
                                pc = next;
                                continue;
                            }
                            if let Some(ArenaPayload::AnnotationProxy {
                                annotation_class,
                                values,
                            }) = arena.get(rh).cloned()
                            {
                                let ann_val = values.get(name.as_str()).cloned().or_else(|| {
                                    arena
                                        .active_closure
                                        .as_ref()
                                        .and_then(|c| {
                                            c.annotation_defaults
                                                .get(&(annotation_class.clone(), name.clone()))
                                                .cloned()
                                        })
                                });
                                if let Some(expected_ty) = result {
                                    let out = match ann_val {
                                        Some(av) => annotation_value_to_wide(&av, arena)?,
                                        None => default_wide_value(*expected_ty),
                                    };
                                    push!(out);
                                }
                                pc = next;
                                continue;
                            }
                        }
                    }
                }
                let closure = arena
                    .active_closure
                    .clone()
                    .ok_or(VmError::Malformed("missing active VerifiedPoolClosure"))?;
                let callee = match kind {
                    PoolCallKind::Static | PoolCallKind::Special => closure
                        .methods
                        .get(&(owner.clone(), name.clone(), descriptor.clone()))
                        .or_else(|| closure.resolve_virtual(owner, owner, name, descriptor))
                        .ok_or_else(|| VmError::UnknownHostCall {
                            offset: 0,
                            class: owner.clone(),
                            method: name.clone(),
                            descriptor: descriptor.clone(),
                        })?,
                    PoolCallKind::Virtual | PoolCallKind::Interface => {
                        let runtime_cls = resolve_runtime_class(&call_args[0], arena, host)
                            .map(Cow::into_owned)
                            .unwrap_or_else(|| owner.clone());
                        match closure.resolve_virtual_checked(
                            &runtime_cls,
                            owner,
                            name,
                            descriptor,
                        )? {
                            Some(m) => m,
                            None => {
                                if closure.hierarchy.contains_key(&runtime_cls) {
                                    return Err(VmError::Tier3DispatchFallback {
                                        class: runtime_cls,
                                        method: name.clone(),
                                        descriptor: descriptor.clone(),
                                    });
                                }
                                return Err(VmError::UnknownHostCall {
                                    offset: 0,
                                    class: owner.clone(),
                                    method: name.clone(),
                                    descriptor: descriptor.clone(),
                                });
                            }
                        }
                    }
                };
                let ret = execute_verified_wide_inner(
                    callee,
                    &call_args,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth + 1,
                )?;
                if let Some(expected_ty) = result {
                    let v = ret.unwrap_or_else(|| default_wide_value(*expected_ty));
                    push!(v);
                }
            }
            Insn::Invoke(kind) => {
                let sig = kind.signature();
                let nargs = sig.params.len() + usize::from(sig.receiver.is_some());
                if stack.len() < nargs {
                    return Err(VmError::StackUnderflow);
                }
                let popped = stack.split_off(stack.len() - nargs);
                let mut narrow_args = Vec::with_capacity(nargs);
                for value in &popped {
                    slots = slots.saturating_sub(value.ty().slot_width());
                    narrow_args.push(value.to_narrow()?);
                }
                reject_arena_escape(
                    host.accepts_arena_handles(),
                    &popped,
                    &format!("{kind:?}"),
                )?;
                let result = host.call(*kind, &narrow_args)?;
                if let Some(WideValue::Ref(handle)) = result.as_ref().map(VmValue::to_wide) {
                    if is_arena_handle(handle) {
                        return Err(VmError::HostError(
                            "host returned a forged arena handle".into(),
                        ));
                    }
                }
                match (sig.result, result) {
                    (Some(expected), Some(v)) if v.ty() == expected => push!(v.to_wide()),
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
            Insn::InvokeMod(kind) => {
                let sig = kind.signature();
                let nargs = sig.elem_pops();
                if stack.len() < nargs {
                    return Err(VmError::StackUnderflow);
                }
                let call_args = stack.split_off(stack.len() - nargs);
                let expected = sig.popped_types();
                for (value, want) in call_args.iter().zip(expected.iter()) {
                    slots = slots.saturating_sub(value.ty().slot_width());
                    if value.ty() != *want {
                        return Err(VmError::TypeMismatch("host call argument kind"));
                    }
                }
                reject_arena_escape(
                    host.accepts_arena_handles(),
                    &call_args,
                    &format!("{kind:?}"),
                )?;
                let result = host.call_wide(*kind, &call_args)?;
                if let Some(WideValue::Ref(handle)) = result.as_ref() {
                    if is_arena_handle(*handle) {
                        return Err(VmError::HostError(
                            "host returned a forged arena handle".into(),
                        ));
                    }
                }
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
            Insn::IShl => {
                let distance = pop_int!();
                let value = pop_int!();
                push!(WideValue::Int(value.wrapping_shl((distance & 0x1F) as u32)));
            }
            Insn::IShr => {
                let distance = pop_int!();
                let value = pop_int!();
                push!(WideValue::Int(
                    value.wrapping_shr((distance & 0x1F) as u32)
                ));
            }
            Insn::IUShr => {
                let distance = pop_int!();
                let value = pop_int!();
                push!(WideValue::Int(
                    ((value as u32) >> ((distance & 0x1F) as u32)) as i32
                ));
            }
            Insn::IAnd => {
                let right = pop_int!();
                let left = pop_int!();
                push!(WideValue::Int(left & right));
            }
            Insn::IOr => {
                let right = pop_int!();
                let left = pop_int!();
                push!(WideValue::Int(left | right));
            }
            Insn::IXor => {
                let right = pop_int!();
                let left = pop_int!();
                push!(WideValue::Int(left ^ right));
            }
            Insn::FRem => {
                let divisor = pop_float!();
                let value = pop_float!();
                // JVMS `frem` is the IEEE remainder (`fmod`), which is what
                // Rust's `%` on `f32` computes.
                push!(WideValue::Float(value % divisor));
            }
            Insn::I2B => {
                let value = pop_int!();
                push!(WideValue::Int(i32::from(value as i8)));
            }
            Insn::I2C => {
                let value = pop_int!();
                push!(WideValue::Int(i32::from(value as u16)));
            }
            Insn::I2S => {
                let value = pop_int!();
                push!(WideValue::Int(i32::from(value as i16)));
            }
            Insn::DupX1 => {
                dup_x(&mut stack, DupX::X1)?;
                slots = wide_value_slots(&stack);
            }
            Insn::DupX2 => {
                dup_x(&mut stack, DupX::X2)?;
                slots = wide_value_slots(&stack);
            }
            Insn::Dup2X1 => {
                dup_x(&mut stack, DupX::Dup2X1)?;
                slots = wide_value_slots(&stack);
            }
            Insn::Dup2X2 => {
                dup_x(&mut stack, DupX::Dup2X2)?;
                slots = wide_value_slots(&stack);
            }
            Insn::NewObject { class } => {
                let handle = arena.alloc_object(class)?;
                push!(WideValue::Ref(handle));
            }
            Insn::InvokeInit {
                class,
                descriptor,
                params,
            } => {
                super::execute_wide_init::wide_invoke_init(
                    class, descriptor, params, &mut stack, &mut slots, arena,
                )?;
            }
            Insn::InvokeSuperInit => {
                let receiver = pop!();
                match receiver {
                    WideValue::Ref(handle) if handle != 0 => {
                        if is_arena_handle(handle) {
                            if let Some(ArenaPayload::Object {
                                class, descriptor, ..
                            }) = arena.get_mut(handle)
                            {
                                if class == "java/lang/Object" && descriptor.is_none() {
                                    *descriptor = Some("()V".to_string());
                                }
                            }
                        }
                    }
                    _ => {
                        return Err(VmError::TypeMismatch(
                            "invokespecial Object/Record.<init> requires non-null receiver",
                        ))
                    }
                }
            }
            Insn::InvokeEnumInit => {
                let ordinal = pop_int!();
                let WideValue::Str(name) = pop!() else {
                    return Err(VmError::TypeMismatch("Enum.<init> name must be String"));
                };
                let receiver = pop!();
                let WideValue::Ref(handle) = receiver else {
                    return Err(VmError::TypeMismatch(
                        "invokespecial Enum.<init> requires non-null receiver",
                    ));
                };
                if handle == 0 {
                    return Err(VmError::TypeMismatch(
                        "invokespecial Enum.<init> requires non-null receiver",
                    ));
                }
                if is_arena_handle(handle) {
                    if let Some(slot) = arena.get_mut(handle) {
                        let enum_cls = slot
                            .class()
                            .unwrap_or(method.class_name.as_str())
                            .to_string();
                        *slot = ArenaPayload::EnumInstance {
                            class: enum_cls,
                            name,
                            ordinal,
                        };
                    }
                }
            }
            Insn::AThrow => {
                let exn = stack.pop().ok_or(VmError::StackUnderflow)?;
                if !exn.is_ref_kind() || matches!(exn, WideValue::Ref(0)) {
                    return Err(VmError::TypeMismatch("athrow requires non-null Throwable"));
                }
                let extra = (method.class_name.as_str(), method.super_class.as_deref());
                let exn_cls = resolve_runtime_class(&exn, arena, host)
                    .map(Cow::into_owned)
                    .unwrap_or_else(|| "<unknown-throwable>".to_string());
                let mut matched_handler: Option<usize> = None;
                for h in &method.exception_handlers {
                    if pc >= h.start_idx && pc < h.end_idx {
                        let catches = match h.catch_type.as_deref() {
                            None => true,
                            Some(catch_cls) => {
                                is_assignable_in_arena(&exn_cls, catch_cls, Some(extra), arena)
                            }
                        };
                        if catches {
                            matched_handler = Some(h.handler_idx);
                            break;
                        }
                    }
                }
                if let Some(handler_pc) = matched_handler {
                    stack.clear();
                    slots = 0;
                    push!(exn);
                    pc = handler_pc;
                    continue;
                }
                let message = extract_throwable_message(&exn, arena);
                return Err(VmError::UncaughtException {
                    class: exn_cls,
                    message,
                });
            }
            Insn::NewArray {
                kind,
                element_class,
            } => {
                let count = pop_int!();
                if count < 0 {
                    return Err(VmError::TypeMismatch("negative array length"));
                }
                let handle = arena.alloc_array(*kind, element_class.clone(), count as usize)?;
                push!(WideValue::Ref(handle));
            }
            Insn::CheckCast { target } => {
                let value = pop!();
                if !value.is_ref_kind() {
                    return Err(VmError::TypeMismatch("checkcast on non-reference value"));
                }
                if matches!(value, WideValue::Ref(0)) || target == "java/lang/Object" {
                    push!(value);
                } else {
                    let extra = (method.class_name.as_str(), method.super_class.as_deref());
                    let actual = resolve_runtime_class(&value, arena, host);
                    match actual {
                        Some(actual_cls)
                            if is_assignable_in_arena(
                                actual_cls.as_ref(),
                                target,
                                Some(extra),
                                arena,
                            ) =>
                        {
                            push!(value);
                        }
                        Some(actual_cls) => {
                            return Err(VmError::ClassCastFailed {
                                actual: actual_cls.into_owned(),
                                expected: target.clone(),
                            })
                        }
                        None => {
                            return Err(VmError::ClassCastFailed {
                                actual: "<unknown-host-ref>".to_string(),
                                expected: target.clone(),
                            })
                        }
                    }
                }
            }
            Insn::InstanceOf { target } => {
                let value = pop!();
                if !value.is_ref_kind() {
                    return Err(VmError::TypeMismatch("instanceof on non-reference value"));
                }
                let matches_target = if matches!(value, WideValue::Ref(0)) {
                    false
                } else if target == "java/lang/Object" {
                    true
                } else {
                    let extra = (method.class_name.as_str(), method.super_class.as_deref());
                    match resolve_runtime_class(&value, arena, host) {
                        Some(actual_cls) => is_assignable_in_arena(
                            actual_cls.as_ref(),
                            target,
                            Some(extra),
                            arena,
                        ),
                        None => false,
                    }
                };
                push!(WideValue::Int(i32::from(matches_target)));
            }
            Insn::StringConcat {
                recipe,
                static_constants,
                params,
            } => {
                let mut dyn_args: Vec<WideValue> = Vec::with_capacity(params.len());
                for _ in params.iter().rev() {
                    dyn_args.push(pop!());
                }
                dyn_args.reverse();
                let mut formatted = Vec::with_capacity(params.len());
                for (&kind, val) in params.iter().zip(dyn_args.iter()) {
                    formatted.push(format_concat_value(kind, val, arena, host)?);
                }
                let mut out = String::new();
                let mut dyn_i = 0usize;
                let mut stat_i = 0usize;
                for ch in recipe.chars() {
                    match ch {
                        '\u{0001}' => {
                            let piece = formatted
                                .get(dyn_i)
                                .ok_or(VmError::Malformed("concat dynamic arg index"))?;
                            dyn_i += 1;
                            if out.len().saturating_add(piece.len()) > MAX_STRING_LEN {
                                return Err(VmError::StringTooLong {
                                    len: out.len().saturating_add(piece.len()),
                                    max: MAX_STRING_LEN,
                                });
                            }
                            out.push_str(piece);
                        }
                        '\u{0002}' => {
                            let piece = static_constants
                                .get(stat_i)
                                .ok_or(VmError::Malformed("concat static arg index"))?;
                            stat_i += 1;
                            if out.len().saturating_add(piece.len()) > MAX_STRING_LEN {
                                return Err(VmError::StringTooLong {
                                    len: out.len().saturating_add(piece.len()),
                                    max: MAX_STRING_LEN,
                                });
                            }
                            out.push_str(piece);
                        }
                        other => {
                            if out.len().saturating_add(other.len_utf8()) > MAX_STRING_LEN {
                                return Err(VmError::StringTooLong {
                                    len: out.len().saturating_add(other.len_utf8()),
                                    max: MAX_STRING_LEN,
                                });
                            }
                            out.push(other);
                        }
                    }
                }
                push!(WideValue::Str(out));
            }
            Insn::RecordObjectMethod {
                op,
                record_class,
                fields,
            } => match op {
                RecordMethodOp::ToString => {
                    let receiver = pop!();
                    if !receiver.is_ref_kind() {
                        return Err(VmError::TypeMismatch(
                            "record toString on non-reference receiver",
                        ));
                    }
                    let simple = record_class
                        .rsplit('/')
                        .next()
                        .unwrap_or(record_class.as_str());
                    let mut out = format!("{simple}[");
                    for (idx, (fname, fdesc, ftype)) in fields.iter().enumerate() {
                        if idx > 0 {
                            out.push_str(", ");
                        }
                        let field_ref = ModFieldRef {
                            class: record_class.clone(),
                            name: fname.clone(),
                            descriptor: fdesc.clone(),
                            value_type: *ftype,
                        };
                        let val = host.get_mod_field_wide(&field_ref)?;
                        let part = match &val {
                            WideValue::Int(v) => v.to_string(),
                            WideValue::Long(v) => v.to_string(),
                            WideValue::Float(v) => format_java_float(*v),
                            WideValue::Double(v) => format_java_double(*v),
                            WideValue::Str(s) => s.clone(),
                            WideValue::Ref(0) => "null".to_string(),
                            WideValue::Ref(h) => format!("ref@{h:x}"),
                        };
                        let addition = format!("{fname}={part}");
                        if out.len().saturating_add(addition.len()) + 1 > MAX_STRING_LEN {
                            return Err(VmError::StringTooLong {
                                len: out.len().saturating_add(addition.len()) + 1,
                                max: MAX_STRING_LEN,
                            });
                        }
                        out.push_str(&addition);
                    }
                    out.push(']');
                    push!(WideValue::Str(out));
                }
                RecordMethodOp::HashCode => {
                    let receiver = pop!();
                    if !receiver.is_ref_kind() {
                        return Err(VmError::TypeMismatch(
                            "record hashCode on non-reference receiver",
                        ));
                    }
                    let mut acc: i32 = 0;
                    for (fname, fdesc, ftype) in fields {
                        let field_ref = ModFieldRef {
                            class: record_class.clone(),
                            name: fname.clone(),
                            descriptor: fdesc.clone(),
                            value_type: *ftype,
                        };
                        let val = host.get_mod_field_wide(&field_ref)?;
                        let h: i32 = match val {
                            WideValue::Int(v) => v,
                            WideValue::Long(v) => (v ^ (v >> 32)) as i32,
                            WideValue::Float(v) => v.to_bits() as i32,
                            WideValue::Double(v) => {
                                let b = v.to_bits();
                                (b ^ (b >> 32)) as i32
                            }
                            WideValue::Str(s) => s
                                .encode_utf16()
                                .fold(0i32, |a, u| a.wrapping_mul(31).wrapping_add(i32::from(u))),
                            WideValue::Ref(r) => r as i32,
                        };
                        acc = acc.wrapping_mul(31).wrapping_add(h);
                    }
                    push!(WideValue::Int(acc));
                }
                RecordMethodOp::Equals => {
                    let other = pop!();
                    let receiver = pop!();
                    if !receiver.is_ref_kind() || !other.is_ref_kind() {
                        return Err(VmError::TypeMismatch(
                            "record equals on non-reference operand",
                        ));
                    }
                    let eq = handle_of(&receiver) == handle_of(&other);
                    push!(WideValue::Int(i32::from(eq)));
                }
            },
            Insn::MakeLambda {
                sam_interface,
                sam_method,
                impl_owner,
                impl_name,
                impl_descriptor,
                impl_is_static,
                capture_types,
            } => {
                let mut captures: Vec<WideValue> = Vec::with_capacity(capture_types.len());
                for want in capture_types.iter().rev() {
                    let val = pop!();
                    if val.ty() != *want && !(val.is_ref_kind() && *want == WideType::Ref) {
                        return Err(VmError::TypeMismatch("lambda capture argument kind"));
                    }
                    captures.push(val);
                }
                captures.reverse();
                let handle = arena.alloc_lambda(
                    sam_interface.clone(),
                    sam_method.clone(),
                    impl_owner.clone(),
                    impl_name.clone(),
                    impl_descriptor.clone(),
                    *impl_is_static,
                    captures,
                )?;
                push!(WideValue::Ref(handle));
            }
            Insn::InvokeSam {
                interface,
                method: sam_method_name,
                params,
                result,
            } => {
                let mut call_args: Vec<WideValue> = Vec::with_capacity(params.len());
                for want in params.iter().rev() {
                    let val = pop!();
                    if val.ty() != *want && !(val.is_ref_kind() && *want == WideType::Ref) {
                        return Err(VmError::TypeMismatch("SAM call argument kind"));
                    }
                    call_args.push(val);
                }
                call_args.reverse();
                let receiver = pop!();
                let out_val = invoke_arena_lambda(
                    &receiver,
                    Some((interface.as_str(), sam_method_name.as_str())),
                    &call_args,
                    method,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?;
                match (result, out_val) {
                    (Some(expected), Some(v))
                        if v.ty() == *expected
                            || (v.is_ref_kind() && *expected == WideType::Ref) =>
                    {
                        push!(v)
                    }
                    (Some(_), Some(_)) => {
                        return Err(VmError::TypeMismatch("lambda return value kind"))
                    }
                    (Some(_), None) => {
                        return Err(VmError::TypeMismatch("lambda returned void for value SAM"))
                    }
                    (None, _) => {}
                }
            }
            Insn::PureJdkCall(op) => {
                if let Err(err) = execute_pure_jdk_op(
                    *op,
                    &mut stack,
                    &mut slots,
                    method.max_stack,
                    method,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                ) {
                    if let VmError::UncaughtException {
                        ref class,
                        ref message,
                    } = err
                    {
                        let extra = (
                            method.class_name.as_str(),
                            method.super_class.as_deref(),
                        );
                        let mut matched_handler: Option<usize> = None;
                        for h in &method.exception_handlers {
                            if pc >= h.start_idx && pc < h.end_idx {
                                let catches = match h.catch_type.as_deref() {
                                    None => true,
                                    Some(catch_cls) => {
                                        is_assignable_in_arena(class, catch_cls, Some(extra), arena)
                                    }
                                };
                                if catches {
                                    matched_handler = Some(h.handler_idx);
                                    break;
                                }
                            }
                        }
                        if let Some(handler_pc) = matched_handler {
                            let args = message
                                .as_ref()
                                .map(|m| vec![WideValue::Str(m.clone())])
                                .unwrap_or_default();
                            let exn_h = arena.alloc(ArenaPayload::Object {
                                class: class.clone(),
                                descriptor: Some("(Ljava/lang/String;)V".to_string()),
                                args,
                            })?;
                            stack.clear();
                            slots = 0;
                            push!(WideValue::Ref(exn_h));
                            pc = handler_pc;
                            continue;
                        }
                    }
                    return Err(err);
                }
            }
            Insn::LdcClass(cls) => {
                let h = arena.intern_class_token(cls)?;
                push!(WideValue::Ref(h));
            }
            Insn::PureConst(kind) => {
                let h = match kind {
                    PureConstKind::BooleanTrue => {
                        arena.alloc_boxed("java/lang/Boolean", WideValue::Int(1))?
                    }
                    PureConstKind::BooleanFalse => {
                        arena.alloc_boxed("java/lang/Boolean", WideValue::Int(0))?
                    }
                    PureConstKind::LocaleRoot => arena.alloc_const_token("java/util/Locale", "ROOT")?,
                    PureConstKind::KotlinUnit => arena.alloc_const_token("kotlin/Unit", "INSTANCE")?,
                    PureConstKind::EmptyList => arena.alloc_list("java/util/List", Vec::new())?,
                    PureConstKind::EmptySet => arena.alloc_set("java/util/Set", Vec::new())?,
                    PureConstKind::EmptyMap => arena.alloc_map("java/util/Map", Vec::new())?,
                    PureConstKind::CodecPrimitive(prim) => arena.alloc_codec(
                        "com/mojang/serialization/codecs/PrimitiveCodec",
                        CodecDescriptor::Primitive(prim),
                    )?,
                    PureConstKind::Log4jLevel(lvl) => {
                        arena.alloc_const_token("org/apache/logging/log4j/Level", lvl)?
                    }
                    PureConstKind::Slf4jLevel(lvl) => {
                        arena.alloc_const_token("org/slf4j/event/Level", lvl)?
                    }
                    PureConstKind::JulLevel(lvl) => {
                        arena.alloc_const_token("java/util/logging/Level", lvl)?
                    }
                    PureConstKind::UtilNilUuid => arena.alloc(ArenaPayload::Uuid { msb: 0, lsb: 0 })?,
                    PureConstKind::UtilTimeSource => arena.alloc_lambda(
                        "java/util/function/LongSupplier".to_string(),
                        "getAsLong".to_string(),
                        "$megu/builtin".to_string(),
                        "nano_time".to_string(),
                        "()J".to_string(),
                        true,
                        Vec::new(),
                    )?,
                    PureConstKind::DurationZero => arena.alloc(ArenaPayload::Duration { nanos: 0 })?,
                    PureConstKind::TimeUnitConst(unit) => {
                        arena.alloc_const_token("java/util/concurrent/TimeUnit", unit)?
                    }
                    PureConstKind::MathContextConst(precision, mode) => {
                        arena.alloc(ArenaPayload::MathContext {
                            precision: *precision,
                            rounding_mode: mode.to_string(),
                        })?
                    }
                    PureConstKind::LocaleTag(tag) => {
                        arena.alloc_const_token("java/util/Locale", tag)?
                    }
                    PureConstKind::Charset(cs) => {
                        arena.alloc_const_token("java/nio/charset/Charset", cs)?
                    }
                    PureConstKind::ByteOrder(ord) => {
                        arena.alloc_const_token("java/nio/ByteOrder", ord)?
                    }
                    PureConstKind::SystemPrintStream(name) => {
                        arena.alloc_const_token("java/io/PrintStream", name)?
                    }
                    PureConstKind::BigNumConst(cls, val) => arena.alloc(ArenaPayload::BigNum {
                        class: cls,
                        value: val.to_string(),
                    })?,
                    PureConstKind::StackWalkerOption(opt) => {
                        arena.alloc_const_token("java/lang/StackWalker$Option", opt)?
                    }
                    PureConstKind::AwtColor(argb) => arena.alloc(ArenaPayload::Color {
                        argb: *argb,
                    })?,
                    PureConstKind::RoundingMode(mode) => {
                        arena.alloc_const_token("java/math/RoundingMode", mode)?
                    }
                    PureConstKind::CodingErrorAction(act) => {
                        arena.alloc_const_token("java/nio/charset/CodingErrorAction", act)?
                    }
                    PureConstKind::AsmTypeConst(desc) => arena.alloc(ArenaPayload::AsmType {
                        descriptor: (*desc).to_string(),
                    })?,
                    PureConstKind::DateTimeFormatterConst(pat) => {
                        arena.alloc(ArenaPayload::DateTimeFormatter {
                            pattern: (*pat).to_string(),
                        })?
                    }
                    PureConstKind::ZoneOffsetConst(tag) => {
                        arena.alloc_const_token("java/time/ZoneOffset", tag)?
                    }
                    PureConstKind::InstantEpoch => arena.alloc(ArenaPayload::DateVal { millis: 0 })?,
                    PureConstKind::TriStateConst(tag) => {
                        arena.alloc_const_token("net/fabricmc/fabric/api/util/TriState", tag)?
                    }
                    PureConstKind::MonthConst(tag) => {
                        arena.alloc_const_token("java/time/Month", tag)?
                    }
                    PureConstKind::ChronoUnitConst(tag) => {
                        arena.alloc_const_token("java/time/temporal/ChronoUnit", tag)?
                    }
                    PureConstKind::DataFixReference => arena.alloc_const_token(
                        "com/mojang/datafixers/DSL$TypeReference",
                        "DATAFIX_REFERENCE",
                    )?,
                    PureConstKind::CollectorCharacteristic(tag) => arena.alloc_const_token(
                        "java/util/stream/Collector$Characteristics",
                        tag,
                    )?,
                };
                push!(WideValue::Ref(h));
            }
            Insn::ReadVec3Coord(axis) => {
                let WideValue::Ref(h) = pop!() else {
                    return Err(VmError::TypeMismatch("Vec3 coord read on non-reference"));
                };
                match arena.get(h) {
                    Some(ArenaPayload::Object { class, args, .. })
                        if class == "net/minecraft/world/phys/Vec3" =>
                    {
                        match args.get(usize::from(*axis)) {
                            Some(WideValue::Double(d)) => push!(WideValue::Double(*d)),
                            _ => {
                                return Err(VmError::TypeMismatch(
                                    "Vec3 arena object missing double coordinate",
                                ))
                            }
                        }
                    }
                    _ => {
                        return Err(VmError::TypeMismatch(
                            "Vec3 coord read requires an initialized arena Vec3",
                        ))
                    }
                }
            }
            Insn::ReadAabbCoord(axis) => {
                let WideValue::Ref(h) = pop!() else {
                    return Err(VmError::TypeMismatch("AABB coord read on non-reference"));
                };
                match arena.get(h) {
                    Some(ArenaPayload::Object { class, args, .. })
                        if class == "net/minecraft/world/phys/AABB" =>
                    {
                        match args.get(usize::from(*axis)) {
                            Some(WideValue::Double(d)) => push!(WideValue::Double(*d)),
                            _ => {
                                return Err(VmError::TypeMismatch(
                                    "AABB arena object missing double coordinate",
                                ))
                            }
                        }
                    }
                    _ => {
                        return Err(VmError::TypeMismatch(
                            "AABB coord read requires an initialized arena AABB",
                        ))
                    }
                }
            }
            Insn::ReadSurfaceField {
                owner,
                name,
                value_type,
            } => {
                let WideValue::Ref(h) = pop!() else {
                    return Err(VmError::TypeMismatch(
                        "surface field read on non-reference",
                    ));
                };
                let resolved = if h == 0 {
                    None
                } else if let Some(overlaid) = arena.host_field_overlays.get(&(h, name.clone())) {
                    Some(overlaid.clone())
                } else {
                    match arena.get(h) {
                        Some(ArenaPayload::PoolObject { fields, .. }) => {
                            fields.get(name.as_str()).cloned()
                        }
                        Some(ArenaPayload::Object { class, args, .. }) => {
                            match (class.as_str(), name.as_str()) {
                                ("net/minecraft/world/level/ChunkPos", "x") => {
                                    args.first().cloned()
                                }
                                ("net/minecraft/world/level/ChunkPos", "z") => {
                                    args.get(1).cloned()
                                }
                                ("net/minecraft/world/phys/Vec2", "x") => args.first().cloned(),
                                ("net/minecraft/world/phys/Vec2", "y") => args.get(1).cloned(),
                                _ => None,
                            }
                        }
                        _ => None,
                    }
                };
                let val = resolved.unwrap_or_else(|| {
                    let _ = owner;
                    match value_type {
                        WideType::Int => WideValue::Int(0),
                        WideType::Long => WideValue::Long(0),
                        WideType::Float => WideValue::Float(0.0),
                        WideType::Double => WideValue::Double(0.0),
                        WideType::Ref => WideValue::Ref(0),
                        WideType::Str => WideValue::Str(String::new()),
                    }
                });
                push!(val);
            }
            Insn::WriteSurfaceField {
                name,
                value_type: _,
            } => {
                let value = pop!();
                let WideValue::Ref(h) = pop!() else {
                    return Err(VmError::TypeMismatch(
                        "surface field write on non-reference",
                    ));
                };
                if h == 0 {
                    return Err(VmError::UncaughtException {
                        class: "java/lang/NullPointerException".to_string(),
                        message: Some(format!("putfield {name} on null")),
                    });
                }
                if is_arena_handle(h) {
                    if let Some(ArenaPayload::PoolObject { fields, .. }) = arena.get_mut(h) {
                        if !fields.contains_key(name.as_str()) && fields.len() >= 128 {
                            return Err(VmError::ArenaExhausted("pool object field cap"));
                        }
                        fields.insert(name.clone(), value);
                    } else {
                        let key = (h, name.clone());
                        if !arena.host_field_overlays.contains_key(&key)
                            && arena.host_field_overlays.len() >= 256
                        {
                            return Err(VmError::ArenaExhausted("host field overlay cap (256)"));
                        }
                        arena.host_field_overlays.insert(key, value);
                    }
                } else {
                    let key = (h, name.clone());
                    if !arena.host_field_overlays.contains_key(&key)
                        && arena.host_field_overlays.len() >= 256
                    {
                        return Err(VmError::ArenaExhausted("host field overlay cap (256)"));
                    }
                    arena.host_field_overlays.insert(key, value);
                }
            }
            Insn::GetSurfaceStatic {
                owner,
                name,
                descriptor,
                value_type,
            } => {
                let val = match value_type {
                    WideType::Int => WideValue::Int(0),
                    WideType::Long => WideValue::Long(0),
                    WideType::Float => WideValue::Float(0.0),
                    WideType::Double => WideValue::Double(0.0),
                    WideType::Str => WideValue::Str(String::new()),
                    WideType::Ref => {
                        let cls_static: &'static str = match descriptor.as_str() {
                            "Lcom/mojang/serialization/Codec;" => "com/mojang/serialization/Codec",
                            "Lcom/mojang/serialization/MapCodec;" => {
                                "com/mojang/serialization/MapCodec"
                            }
                            "Lnet/minecraft/network/codec/StreamCodec;" => {
                                "net/minecraft/network/codec/StreamCodec"
                            }
                            _ => "java/lang/Object",
                        };
                        let h = arena.alloc(ArenaPayload::Object {
                            class: if cls_static != "java/lang/Object" {
                                cls_static.to_string()
                            } else if descriptor.starts_with('L') && descriptor.ends_with(';') {
                                descriptor[1..descriptor.len() - 1].to_string()
                            } else {
                                owner.clone()
                            },
                            descriptor: Some(format!("{owner}.{name}")),
                            args: Vec::new(),
                        })?;
                        WideValue::Ref(h)
                    }
                };
                push!(val);
            }
            Insn::ArrayLength => {
                let handle = pop_array_handle!();
                match arena.get(handle) {
                    Some(ArenaPayload::Array { elements, .. }) => {
                        push!(WideValue::Int(elements.len() as i32))
                    }
                    _ => return Err(VmError::TypeMismatch("arraylength on a non-array")),
                }
            }
            Insn::ArrayLoad(kind) => {
                let index = pop_int!();
                let handle = pop_array_handle!();
                let elements = match arena.get(handle) {
                    Some(ArenaPayload::Array {
                        kind: allocated,
                        elements,
                        ..
                    }) if allocated == kind
                        || (*allocated == ArrayKind::Boolean && *kind == ArrayKind::Byte) =>
                    {
                        elements
                    }
                    Some(ArenaPayload::Array { .. }) => {
                        return Err(VmError::TypeMismatch("array element kind"))
                    }
                    _ => return Err(VmError::TypeMismatch("*aload on a non-array")),
                };
                let element = array_element(elements, index)?;
                push!(element);
            }
            Insn::ArrayStore(kind) => {
                let value = pop!();
                let index = pop_int!();
                let handle = pop_array_handle!();
                let (allocated_kind, elements) = match arena.get_mut(handle) {
                    Some(ArenaPayload::Array {
                        kind: allocated,
                        elements,
                        ..
                    }) if *allocated == *kind
                        || (*allocated == ArrayKind::Boolean && *kind == ArrayKind::Byte) =>
                    {
                        (*allocated, elements)
                    }
                    Some(ArenaPayload::Array { .. }) => {
                        return Err(VmError::TypeMismatch("array element kind"))
                    }
                    _ => return Err(VmError::TypeMismatch("*astore on a non-array")),
                };
                let coerced = allocated_kind.coerce(&value)?;
                let slot = array_index(elements.len(), index)?;
                elements[slot] = coerced;
            }
            Insn::MonitorEnter => {
                let target = pop!();
                if !target.is_ref_kind() {
                    return Err(VmError::TypeMismatch("monitorenter on non-reference"));
                }
                arena.monitor_enter(handle_of(&target))?;
            }
            Insn::MonitorExit => {
                let target = pop!();
                if !target.is_ref_kind() {
                    return Err(VmError::TypeMismatch("monitorexit on non-reference"));
                }
                arena.monitor_exit(handle_of(&target))?;
            }
            Insn::MultiANewArray {
                element_class,
                dims,
            } => {
                let mut counts = Vec::with_capacity(usize::from(*dims));
                for _ in 0..*dims {
                    let c = pop_int!();
                    if c < 0 {
                        return Err(VmError::TypeMismatch("negative multianewarray length"));
                    }
                    counts.push(c as usize);
                }
                counts.reverse();
                let h = alloc_multidim_array(arena, element_class, &counts)?;
                push!(WideValue::Ref(h));
            }
            Insn::SwitchBootstrap { is_enum, labels } => {
                let restart = pop_int!();
                let selector = pop!();
                let extra = (method.class_name.as_str(), method.super_class.as_deref());
                let idx = eval_switch_bootstrap(*is_enum, labels, &selector, restart, extra, arena, host)?;
                push!(WideValue::Int(idx));
            }
            Insn::ArrayClone => {
                let h = pop_array_handle!();
                let cloned = match arena.get(h) {
                    Some(ArenaPayload::Array {
                        kind,
                        element_class,
                        elements,
                    }) => ArenaPayload::Array {
                        kind: *kind,
                        element_class: element_class.clone(),
                        elements: elements.clone(),
                    },
                    _ => return Err(VmError::TypeMismatch("array clone on non-array")),
                };
                let nh = arena.alloc(cloned)?;
                push!(WideValue::Ref(nh));
            }
            Insn::ClientOnlyTrap { owner, member, .. } => {
                return Err(VmError::ClientOnlyApiOnServer {
                    owner: owner.clone(),
                    member: member.clone(),
                });
            }
            Insn::Tier3CallTrap {
                class,
                method,
                descriptor,
                ..
            } => {
                return Err(VmError::Tier3DispatchFallback {
                    class: class.clone(),
                    method: method.clone(),
                    descriptor: descriptor.clone(),
                });
            }
            Insn::AbsentOptionalDepTrap { owner, member, .. } => {
                return Err(VmError::AbsentOptionalDepOnServer {
                    owner: owner.clone(),
                    member: member.clone(),
                });
            }
            Insn::PopGoto { pops, target } => {
                for _ in 0..*pops {
                    let _ = pop!();
                }
                pc = *target;
                continue;
            }
            Insn::PopN(pops) => {
                for _ in 0..*pops {
                    let _ = pop!();
                }
            }
            Insn::Return => {
                if arena.monitor_total_depth() != entry_monitor_depth {
                    return Err(VmError::IllegalMonitorState(
                        "unbalanced monitor on method return",
                    ));
                }
                return Ok(None);
            }
            Insn::IReturn => {
                let v = stack.pop().ok_or(VmError::StackUnderflow)?;
                if v.ty() != WideType::Int {
                    return Err(VmError::TypeMismatch("ireturn of non-Int value"));
                }
                if arena.monitor_total_depth() != entry_monitor_depth {
                    return Err(VmError::IllegalMonitorState(
                        "unbalanced monitor on method return",
                    ));
                }
                return Ok(Some(v));
            }
            Insn::FReturn => {
                let v = stack.pop().ok_or(VmError::StackUnderflow)?;
                if v.ty() != WideType::Float {
                    return Err(VmError::TypeMismatch("freturn of non-Float value"));
                }
                if arena.monitor_total_depth() != entry_monitor_depth {
                    return Err(VmError::IllegalMonitorState(
                        "unbalanced monitor on method return",
                    ));
                }
                return Ok(Some(v));
            }
            Insn::LReturn => {
                let v = stack.pop().ok_or(VmError::StackUnderflow)?;
                if v.ty() != WideType::Long {
                    return Err(VmError::TypeMismatch("lreturn of non-Long value"));
                }
                if arena.monitor_total_depth() != entry_monitor_depth {
                    return Err(VmError::IllegalMonitorState(
                        "unbalanced monitor on method return",
                    ));
                }
                return Ok(Some(v));
            }
            Insn::DReturn => {
                let v = stack.pop().ok_or(VmError::StackUnderflow)?;
                if v.ty() != WideType::Double {
                    return Err(VmError::TypeMismatch("dreturn of non-Double value"));
                }
                if arena.monitor_total_depth() != entry_monitor_depth {
                    return Err(VmError::IllegalMonitorState(
                        "unbalanced monitor on method return",
                    ));
                }
                return Ok(Some(v));
            }
            Insn::AReturn => {
                let v = stack.pop().ok_or(VmError::StackUnderflow)?;
                if !v.is_ref_kind() {
                    return Err(VmError::TypeMismatch("areturn of non-reference value"));
                }
                if arena.monitor_total_depth() != entry_monitor_depth {
                    return Err(VmError::IllegalMonitorState(
                        "unbalanced monitor on method return",
                    ));
                }
                return Ok(Some(v));
            }
            Insn::Goto { target } => {
                next = *target;
            }
        }
        pc = next;
    }
}
