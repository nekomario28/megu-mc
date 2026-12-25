// SPDX-License-Identifier: LGPL-3.0-or-later
//! The extension-pure executor: shaded-library and Guava/Kotlin extension intrinsics that need
//! no host call and no JVM.

use super::*;

pub(super) fn execute_ext_pure_op(
    op: ExtPureOp,
    stack: &mut Vec<WideValue>,
    slots: &mut usize,
    max_stack: usize,
    caller: &VerifiedMethod,
    host: &dyn WideSubsetVmHost,
    arena: &mut HookArena,
) -> Result<(), VmError> {
    macro_rules! pop {
        () => {
            match stack.pop() {
                Some(value) => {
                    *slots = slots.saturating_sub(value.ty().slot_width());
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
    macro_rules! pop_ref_handle {
        ($msg:expr) => {
            match pop!() {
                WideValue::Ref(h) if h != 0 => h,
                _ => return Err(VmError::TypeMismatch($msg)),
            }
        };
    }
    macro_rules! push {
        ($val:expr) => {{
            let v: WideValue = $val;
            *slots += v.ty().slot_width();
            if *slots > max_stack {
                return Err(VmError::VerifyStackOverflow { offset: 0 });
            }
            stack.push(v);
        }};
    }

    match op {
        ExtPureOp::SystemArraycopy => {
            let len = pop_int!();
            let dest_pos = pop_int!();
            let dest_h = pop_ref_handle!("System.arraycopy null dest");
            let src_pos = pop_int!();
            let src_h = pop_ref_handle!("System.arraycopy null src");
            if len < 0 || src_pos < 0 || dest_pos < 0 {
                return Err(VmError::TypeMismatch("System.arraycopy negative index/length"));
            }
            let (src_pos, dest_pos, len) = (src_pos as usize, dest_pos as usize, len as usize);
            let slice = match arena.get(src_h) {
                Some(ArenaPayload::Array { elements, .. }) => {
                    if src_pos.saturating_add(len) > elements.len() {
                        return Err(VmError::TypeMismatch("System.arraycopy src bounds"));
                    }
                    elements[src_pos..src_pos + len].to_vec()
                }
                _ => return Err(VmError::TypeMismatch("System.arraycopy src not array")),
            };
            match arena.get_mut(dest_h) {
                Some(ArenaPayload::Array { elements, .. }) => {
                    if dest_pos.saturating_add(len) > elements.len() {
                        return Err(VmError::TypeMismatch("System.arraycopy dest bounds"));
                    }
                    for (i, item) in slice.into_iter().enumerate() {
                        elements[dest_pos + i] = item;
                    }
                }
                _ => return Err(VmError::TypeMismatch("System.arraycopy dest not array")),
            }
        }
        ExtPureOp::SystemIdentityHashCode => {
            let v = pop!();
            let hash = match v {
                WideValue::Ref(h) => h as i32,
                WideValue::Str(s) => s.bytes().fold(0i32, |acc, b| acc.wrapping_mul(31).wrapping_add(i32::from(b))),
                WideValue::Int(i) => i,
                WideValue::Long(l) => (l ^ (l >> 32)) as i32,
                WideValue::Float(f) => f.to_bits() as i32,
                WideValue::Double(d) => {
                    let b = d.to_bits();
                    (b ^ (b >> 32)) as i32
                }
            };
            push!(WideValue::Int(hash));
        }
        ExtPureOp::SystemCurrentTimeMillis => push!(WideValue::Long(0)),
        ExtPureOp::SystemNanoTime => push!(WideValue::Long(0)),
        ExtPureOp::SystemLineSeparator => push!(WideValue::Str("\n".to_string())),
        ExtPureOp::PrintStreamPrint0 => {
            let _stream = pop!();
            arena.record_log(String::new());
        }
        ExtPureOp::PrintStreamPrint1(kind) => {
            let val = pop!();
            let _stream = pop!();
            let text = format_concat_value(kind, &val, arena, host)?;
            arena.record_log(text);
        }
        ExtPureOp::ReflectArrayNewInstance => {
            let len = pop_int!();
            let cls_h = pop_ref_handle!("Array.newInstance null componentType");
            if len < 0 {
                return Err(VmError::TypeMismatch("Array.newInstance negative length"));
            }
            let comp = match arena.get(cls_h) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => return Err(VmError::TypeMismatch("Array.newInstance requires ClassToken")),
            };
            let base = strip_array_base_class(&comp).unwrap_or(&comp);
            if is_forbidden_class(base) {
                return Err(VmError::ForbiddenHostClass {
                    offset: 0,
                    class: comp,
                });
            }
            let (kind, elem_cls) = match comp.as_str() {
                "Z" => (ArrayKind::Boolean, None),
                "B" => (ArrayKind::Byte, None),
                "C" => (ArrayKind::Char, None),
                "S" => (ArrayKind::Short, None),
                "I" => (ArrayKind::Int, None),
                "J" => (ArrayKind::Long, None),
                "F" => (ArrayKind::Float, None),
                "D" => (ArrayKind::Double, None),
                _ => (ArrayKind::Ref, Some(comp)),
            };
            let h = arena.alloc_array(kind, elem_cls, len as usize)?;
            push!(WideValue::Ref(h));
        }
        ExtPureOp::ReflectArrayGetLength => {
            let arr_h = pop_ref_handle!("Array.getLength null");
            let len = match arena.get(arr_h) {
                Some(ArenaPayload::Array { elements, .. }) => elements.len() as i32,
                _ => return Err(VmError::TypeMismatch("Array.getLength on non-array")),
            };
            push!(WideValue::Int(len));
        }
        ExtPureOp::ReflectArrayGet(which) => {
            let idx = pop_int!();
            let arr_h = pop_ref_handle!("Array.get null");
            let elem = match arena.get(arr_h) {
                Some(ArenaPayload::Array { elements, .. }) => {
                    if idx < 0 || (idx as usize) >= elements.len() {
                        return Err(VmError::UncaughtException {
                            class: "java/lang/ArrayIndexOutOfBoundsException".to_string(),
                            message: Some(idx.to_string()),
                        });
                    }
                    elements[idx as usize].clone()
                }
                _ => return Err(VmError::TypeMismatch("Array.get on non-array")),
            };
            match which {
                0 => {
                    let boxed = match elem {
                        WideValue::Int(v) => {
                            WideValue::Ref(arena.alloc(ArenaPayload::Boxed {
                                class: "java/lang/Integer",
                                value: WideValue::Int(v),
                            })?)
                        }
                        WideValue::Long(v) => {
                            WideValue::Ref(arena.alloc(ArenaPayload::Boxed {
                                class: "java/lang/Long",
                                value: WideValue::Long(v),
                            })?)
                        }
                        WideValue::Float(v) => {
                            WideValue::Ref(arena.alloc(ArenaPayload::Boxed {
                                class: "java/lang/Float",
                                value: WideValue::Float(v),
                            })?)
                        }
                        WideValue::Double(v) => {
                            WideValue::Ref(arena.alloc(ArenaPayload::Boxed {
                                class: "java/lang/Double",
                                value: WideValue::Double(v),
                            })?)
                        }
                        other => other,
                    };
                    push!(boxed);
                }
                1 => push!(WideValue::Int(match elem {
                    WideValue::Int(v) => v,
                    _ => 0,
                })),
                2 => push!(WideValue::Float(match elem {
                    WideValue::Float(v) => v,
                    WideValue::Int(v) => v as f32,
                    _ => 0.0,
                })),
                3 => push!(WideValue::Long(match elem {
                    WideValue::Long(v) => v,
                    WideValue::Int(v) => i64::from(v),
                    _ => 0,
                })),
                4 => push!(WideValue::Double(match elem {
                    WideValue::Double(v) => v,
                    WideValue::Float(v) => f64::from(v),
                    WideValue::Long(v) => v as f64,
                    WideValue::Int(v) => f64::from(v),
                    _ => 0.0,
                })),
                _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
            }
        }
        ExtPureOp::ReflectArraySet(_which) => {
            let val = pop!();
            let idx = pop_int!();
            let arr_h = pop_ref_handle!("Array.set null");
            match arena.get_mut(arr_h) {
                Some(ArenaPayload::Array { elements, .. }) => {
                    if idx < 0 || (idx as usize) >= elements.len() {
                        return Err(VmError::UncaughtException {
                            class: "java/lang/ArrayIndexOutOfBoundsException".to_string(),
                            message: Some(idx.to_string()),
                        });
                    }
                    elements[idx as usize] = val;
                }
                _ => return Err(VmError::TypeMismatch("Array.set on non-array")),
            }
        }
        ExtPureOp::LongAdderOp(which) => match which {
            0 | 5 | 6 => {
                let h = pop_ref_handle!("LongAdder op on null");
                if let Some(ArenaPayload::Atomic {
                    value: WideValue::Long(v),
                    ..
                }) = arena.get_mut(h)
                {
                    match which {
                        0 => *v = v.wrapping_add(1),
                        5 => *v = v.wrapping_sub(1),
                        _ => *v = 0,
                    }
                }
            }
            1 => {
                let delta = match pop!() {
                    WideValue::Long(l) => l,
                    WideValue::Int(i) => i64::from(i),
                    _ => 0,
                };
                let h = pop_ref_handle!("LongAdder.add on null");
                if let Some(ArenaPayload::Atomic {
                    value: WideValue::Long(v),
                    ..
                }) = arena.get_mut(h)
                {
                    *v = v.wrapping_add(delta);
                }
            }
            2 | 7 => {
                let h = pop_ref_handle!("LongAdder.sum on null");
                let cur = match arena.get_mut(h) {
                    Some(ArenaPayload::Atomic {
                        value: WideValue::Long(v),
                        ..
                    }) => {
                        let out = *v;
                        if which == 7 {
                            *v = 0;
                        }
                        out
                    }
                    _ => 0,
                };
                push!(WideValue::Long(cur));
            }
            3 => {
                let h = pop_ref_handle!("LongAdder.intValue on null");
                let cur = match arena.get(h) {
                    Some(ArenaPayload::Atomic {
                        value: WideValue::Long(v),
                        ..
                    }) => *v as i32,
                    _ => 0,
                };
                push!(WideValue::Int(cur));
            }
            8 => {
                let h = pop_ref_handle!("LongAdder.floatValue on null");
                let cur = match arena.get(h) {
                    Some(ArenaPayload::Atomic {
                        value: WideValue::Long(v),
                        ..
                    }) => *v as f32,
                    _ => 0.0,
                };
                push!(WideValue::Float(cur));
            }
            4 => {
                let h = pop_ref_handle!("LongAdder.doubleValue on null");
                let cur = match arena.get(h) {
                    Some(ArenaPayload::Atomic {
                        value: WideValue::Long(v),
                        ..
                    }) => *v as f64,
                    _ => 0.0,
                };
                push!(WideValue::Double(cur));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        ExtPureOp::DoubleAdderOp(which) => match which {
            0 => {
                let h = pop_ref_handle!("DoubleAdder.reset on null");
                if let Some(ArenaPayload::Atomic {
                    value: WideValue::Double(v),
                    ..
                }) = arena.get_mut(h)
                {
                    *v = 0.0;
                }
            }
            1 => {
                let delta = match pop!() {
                    WideValue::Double(d) => d,
                    WideValue::Float(f) => f64::from(f),
                    _ => 0.0,
                };
                let h = pop_ref_handle!("DoubleAdder.add on null");
                if let Some(ArenaPayload::Atomic {
                    value: WideValue::Double(v),
                    ..
                }) = arena.get_mut(h)
                {
                    *v += delta;
                }
            }
            2 | 4 => {
                let h = pop_ref_handle!("DoubleAdder.sum on null");
                let cur = match arena.get_mut(h) {
                    Some(ArenaPayload::Atomic {
                        value: WideValue::Double(v),
                        ..
                    }) => {
                        let out = *v;
                        if which == 4 {
                            *v = 0.0;
                        }
                        out
                    }
                    _ => 0.0,
                };
                push!(WideValue::Double(cur));
            }
            5 => {
                let h = pop_ref_handle!("DoubleAdder.longValue on null");
                let cur = match arena.get(h) {
                    Some(ArenaPayload::Atomic {
                        value: WideValue::Double(v),
                        ..
                    }) => *v as i64,
                    _ => 0,
                };
                push!(WideValue::Long(cur));
            }
            3 => {
                let h = pop_ref_handle!("DoubleAdder.intValue on null");
                let cur = match arena.get(h) {
                    Some(ArenaPayload::Atomic {
                        value: WideValue::Double(v),
                        ..
                    }) => *v as i32,
                    _ => 0,
                };
                push!(WideValue::Int(cur));
            }
            6 => {
                let h = pop_ref_handle!("DoubleAdder.floatValue on null");
                let cur = match arena.get(h) {
                    Some(ArenaPayload::Atomic {
                        value: WideValue::Double(v),
                        ..
                    }) => *v as f32,
                    _ => 0.0,
                };
                push!(WideValue::Float(cur));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        ExtPureOp::ClassGetCanonicalName | ExtPureOp::ClassGetTypeName => {
            let h = pop_ref_handle!("Class name on null");
            let cls = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => class.replace(['/', '$'], "."),
                _ => return Err(VmError::TypeMismatch("expected ClassToken")),
            };
            push!(WideValue::Str(cls));
        }
        ExtPureOp::ClassGetPackageName => {
            let h = pop_ref_handle!("Class.getPackageName on null");
            let pkg = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => class
                    .rsplit_once('/')
                    .map(|(p, _)| p.replace('/', "."))
                    .unwrap_or_default(),
                _ => return Err(VmError::TypeMismatch("expected ClassToken")),
            };
            push!(WideValue::Str(pkg));
        }
        ExtPureOp::ClassIsArray => {
            let h = pop_ref_handle!("Class.isArray on null");
            let yes = matches!(
                arena.get(h),
                Some(ArenaPayload::ClassToken { class }) if class.starts_with('[')
            );
            push!(WideValue::Int(i32::from(yes)));
        }
        ExtPureOp::ClassIsInterface => {
            let h = pop_ref_handle!("Class.isInterface on null");
            let cls = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => class.as_str(),
                _ => return Err(VmError::TypeMismatch("expected ClassToken")),
            };
            let yes = matches!(
                cls,
                "java/util/List"
                    | "java/util/Set"
                    | "java/util/Map"
                    | "java/util/Collection"
                    | "java/lang/Iterable"
                    | "java/lang/Runnable"
                    | "java/lang/Comparable"
                    | "java/lang/CharSequence"
                    | "java/io/Serializable"
                    | "java/lang/Cloneable"
            );
            push!(WideValue::Int(i32::from(yes)));
        }
        ExtPureOp::ClassGetComponentType => {
            let h = pop_ref_handle!("Class.getComponentType on null");
            let comp = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => {
                    class.strip_prefix('[').map(|rest| {
                        rest.strip_prefix('L')
                            .and_then(|s| s.strip_suffix(';'))
                            .unwrap_or(rest)
                            .to_string()
                    })
                }
                _ => return Err(VmError::TypeMismatch("expected ClassToken")),
            };
            if let Some(c) = comp {
                let ch = arena.intern_class_token(&c)?;
                push!(WideValue::Ref(ch));
            } else {
                push!(WideValue::Ref(0));
            }
        }
        ExtPureOp::ClassGetSuperclass => {
            let h = pop_ref_handle!("Class.getSuperclass on null");
            let cls = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => return Err(VmError::TypeMismatch("expected ClassToken")),
            };
            let sup = if cls == "java/lang/Object" || cls.len() == 1 {
                None
            } else if cls == caller.class_name {
                caller.super_class.clone()
            } else if let Some(entry) = shim_surface().class(&cls) {
                entry.super_class.clone()
            } else {
                Some("java/lang/Object".to_string())
            };
            if let Some(s) = sup {
                let sh = arena.intern_class_token(&s)?;
                push!(WideValue::Ref(sh));
            } else {
                push!(WideValue::Ref(0));
            }
        }
        ExtPureOp::ClassGetInterfaces => {
            let h = pop_ref_handle!("Class.getInterfaces on null");
            let cls = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => return Err(VmError::TypeMismatch("expected ClassToken")),
            };
            let ifaces: Vec<String> = shim_surface()
                .class(&cls)
                .map(|c| c.interfaces.clone())
                .unwrap_or_default();
            let mut elems = Vec::with_capacity(ifaces.len());
            for iface in ifaces {
                elems.push(WideValue::Ref(arena.intern_class_token(&iface)?));
            }
            let arr = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Ref,
                element_class: Some("java/lang/Class".to_string()),
                elements: elems,
            })?;
            push!(WideValue::Ref(arr));
        }
        ExtPureOp::ClassDesiredAssertionStatus => {
            let _h = pop_ref_handle!("Class.desiredAssertionStatus on null");
            push!(WideValue::Int(0));
        }
        ExtPureOp::ClassAsSubclass => {
            let super_h = pop_ref_handle!("Class.asSubclass null target");
            let self_h = pop_ref_handle!("Class.asSubclass null receiver");
            let (self_cls, super_cls) = match (arena.get(self_h), arena.get(super_h)) {
                (
                    Some(ArenaPayload::ClassToken { class: a }),
                    Some(ArenaPayload::ClassToken { class: b }),
                ) => (a.clone(), b.clone()),
                _ => return Err(VmError::TypeMismatch("Class.asSubclass requires ClassTokens")),
            };
            let extra = (caller.class_name.as_str(), caller.super_class.as_deref());
            if !shim_surface().is_assignable_with_extra(&self_cls, &super_cls, Some(extra)) {
                return Err(VmError::ClassCastFailed {
                    actual: self_cls,
                    expected: super_cls,
                });
            }
            push!(WideValue::Ref(self_h));
        }
        ExtPureOp::ThrowableAddSuppressed => {
            let _suppressed = pop!();
            let _recv = pop_ref_handle!("Throwable.addSuppressed null");
        }
        ExtPureOp::StringSplit(has_limit) => {
            let limit = if has_limit { pop_int!() } else { 0 };
            let sep = unescape_literal_pattern(&extract_char_sequence(&pop!(), arena)?);
            let s = extract_char_sequence(&pop!(), arena)?;
            let mut parts: Vec<String> = if sep.is_empty() {
                s.chars().map(|c| c.to_string()).collect()
            } else if limit > 0 {
                s.splitn(limit as usize, sep.as_str())
                    .map(str::to_string)
                    .collect()
            } else {
                s.split(sep.as_str()).map(str::to_string).collect()
            };
            if limit == 0 {
                while parts.len() > 1 && parts.last().is_some_and(String::is_empty) {
                    parts.pop();
                }
            }
            if parts.len() > MAX_ARENA_ARRAY_LEN {
                return Err(VmError::ArenaExhausted("String.split element cap"));
            }
            let elems = parts.into_iter().map(WideValue::Str).collect();
            let arr = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Ref,
                element_class: Some("java/lang/String".to_string()),
                elements: elems,
            })?;
            push!(WideValue::Ref(arr));
        }
        ExtPureOp::StringMatches => {
            let pat = unescape_literal_pattern(&extract_char_sequence(&pop!(), arena)?);
            let s = extract_char_sequence(&pop!(), arena)?;
            push!(WideValue::Int(i32::from(s == pat || pat == ".*")));
        }
        ExtPureOp::StringReplaceRegex(all) => {
            let repl = extract_char_sequence(&pop!(), arena)?;
            let pat = unescape_literal_pattern(&extract_char_sequence(&pop!(), arena)?);
            let s = extract_char_sequence(&pop!(), arena)?;
            let out = if all {
                s.replace(pat.as_str(), repl.as_str())
            } else {
                s.replacen(pat.as_str(), repl.as_str(), 1)
            };
            if out.len() > MAX_STRING_LEN {
                return Err(VmError::StringTooLong {
                    len: out.len(),
                    max: MAX_STRING_LEN,
                });
            }
            push!(WideValue::Str(out));
        }
        ExtPureOp::StringIsBlank => {
            let s = extract_char_sequence(&pop!(), arena)?;
            push!(WideValue::Int(i32::from(s.trim().is_empty())));
        }
        ExtPureOp::StringGetBytes(has_charset) => {
            if has_charset {
                let _cs = pop!();
            }
            let s = extract_char_sequence(&pop!(), arena)?;
            let bytes = s.as_bytes();
            if bytes.len() > MAX_ARENA_ARRAY_LEN {
                return Err(VmError::ArenaExhausted("String.getBytes element cap"));
            }
            let elems = bytes.iter().map(|&b| WideValue::Int(i32::from(b as i8))).collect();
            let arr = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Byte,
                element_class: None,
                elements: elems,
            })?;
            push!(WideValue::Ref(arr));
        }
        ExtPureOp::StringToCharArray => {
            let s = extract_char_sequence(&pop!(), arena)?;
            let units: Vec<u16> = s.encode_utf16().collect();
            if units.len() > MAX_ARENA_ARRAY_LEN {
                return Err(VmError::ArenaExhausted("String.toCharArray element cap"));
            }
            let elems = units.into_iter().map(|c| WideValue::Int(i32::from(c))).collect();
            let arr = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Char,
                element_class: None,
                elements: elems,
            })?;
            push!(WideValue::Ref(arr));
        }
        ExtPureOp::StringCodePointAt => {
            let idx = pop_int!();
            let s = extract_char_sequence(&pop!(), arena)?;
            let cp = s
                .chars()
                .nth(usize::try_from(idx).map_err(|_| VmError::TypeMismatch("negative index"))?)
                .ok_or(VmError::TypeMismatch("String.codePointAt index out of bounds"))?
                as i32;
            push!(WideValue::Int(cp));
        }
        ExtPureOp::ObjectsHash => {
            let val = pop!();
            let hash = match val {
                WideValue::Ref(0) => 0i32,
                WideValue::Ref(h) => match arena.get(h) {
                    Some(ArenaPayload::Array { elements, .. }) => {
                        let mut acc = 1i32;
                        for elem in elements {
                            let eh = match elem {
                                WideValue::Int(i) => *i,
                                WideValue::Long(l) => (*l ^ (*l >> 32)) as i32,
                                WideValue::Float(f) => f.to_bits() as i32,
                                WideValue::Double(d) => {
                                    let b = d.to_bits();
                                    (b ^ (b >> 32)) as i32
                                }
                                WideValue::Str(s) => s.bytes().fold(0i32, |a, b| a.wrapping_mul(31).wrapping_add(i32::from(b))),
                                WideValue::Ref(r) => *r as i32,
                            };
                            acc = acc.wrapping_mul(31).wrapping_add(eh);
                        }
                        acc
                    }
                    _ => h as i32,
                },
                _ => 0,
            };
            push!(WideValue::Int(hash));
        }
        ExtPureOp::FunctionIdentity => {
            let h = arena.alloc_lambda(
                "java/util/function/Function".to_string(),
                "apply".to_string(),
                "java/util/Objects".to_string(),
                "requireNonNull".to_string(),
                "(Ljava/lang/Object;)Ljava/lang/Object;".to_string(),
                true,
                Vec::new(),
            )?;
            push!(WideValue::Ref(h));
        }
        ExtPureOp::NumberIntValue
        | ExtPureOp::NumberLongValue
        | ExtPureOp::NumberFloatValue
        | ExtPureOp::NumberDoubleValue
        | ExtPureOp::NumberByteValue
        | ExtPureOp::NumberShortValue => {
            let h = pop_ref_handle!("Number.*Value on null");
            let num: f64 = match arena.get(h) {
                Some(ArenaPayload::Boxed { value, .. }) | Some(ArenaPayload::Atomic { value, .. }) => {
                    match value {
                        WideValue::Int(v) => f64::from(*v),
                        WideValue::Long(v) => *v as f64,
                        WideValue::Float(v) => f64::from(*v),
                        WideValue::Double(v) => *v,
                        _ => return Err(VmError::TypeMismatch("non-numeric boxed value")),
                    }
                }
                Some(ArenaPayload::BigNum { value, .. }) => {
                    value.parse::<f64>().unwrap_or(0.0)
                }
                _ => return Err(VmError::TypeMismatch("Number.*Value on non-Number")),
            };
            match op {
                ExtPureOp::NumberIntValue => push!(WideValue::Int(num as i32)),
                ExtPureOp::NumberLongValue => push!(WideValue::Long(num as i64)),
                ExtPureOp::NumberFloatValue => push!(WideValue::Float(num as f32)),
                ExtPureOp::NumberDoubleValue => push!(WideValue::Double(num)),
                ExtPureOp::NumberByteValue => push!(WideValue::Int(i32::from(num as i8))),
                ExtPureOp::NumberShortValue => push!(WideValue::Int(i32::from(num as i16))),
                _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
            }
        }
        ExtPureOp::DequeOffer => {
            let elem = pop!();
            let h = pop_ref_handle!("Deque.offer null");
            match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    if items.len() >= MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::ArenaExhausted("arena deque element cap"));
                    }
                    items.push(elem);
                    push!(WideValue::Int(1));
                }
                _ => return Err(VmError::TypeMismatch("Deque.offer requires List/Deque")),
            }
        }
        ExtPureOp::DequePoll => {
            let h = pop_ref_handle!("Deque.poll null");
            let val = match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    if items.is_empty() {
                        WideValue::Ref(0)
                    } else {
                        items.remove(0)
                    }
                }
                _ => return Err(VmError::TypeMismatch("Deque.poll requires List/Deque")),
            };
            push!(val);
        }
        ExtPureOp::DequePeek | ExtPureOp::DequeGetFirst => {
            let h = pop_ref_handle!("Deque.peek null");
            let val = match arena.get(h) {
                Some(ArenaPayload::List { items, .. }) => items
                    .first()
                    .cloned()
                    .unwrap_or(WideValue::Ref(0)),
                _ => return Err(VmError::TypeMismatch("Deque.peek requires List/Deque")),
            };
            push!(val);
        }
        ExtPureOp::DequePush => {
            let elem = pop!();
            let h = pop_ref_handle!("Deque.push null");
            match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    if items.len() >= MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::ArenaExhausted("arena deque element cap"));
                    }
                    items.insert(0, elem);
                }
                _ => return Err(VmError::TypeMismatch("Deque.push requires List/Deque")),
            }
        }
        ExtPureOp::DequePop => {
            let h = pop_ref_handle!("Deque.pop null");
            let val = match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    if items.is_empty() {
                        return Err(VmError::TypeMismatch("Deque.pop on empty deque"));
                    }
                    items.remove(0)
                }
                _ => return Err(VmError::TypeMismatch("Deque.pop requires List/Deque")),
            };
            push!(val);
        }
        ExtPureOp::DequeAddLast => {
            let elem = pop!();
            let h = pop_ref_handle!("Deque.addLast null");
            match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    if items.len() >= MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::ArenaExhausted("arena deque element cap"));
                    }
                    items.push(elem);
                }
                _ => return Err(VmError::TypeMismatch("Deque.addLast requires List/Deque")),
            }
        }
        ExtPureOp::DequeGetLast => {
            let h = pop_ref_handle!("Deque.getLast null");
            let val = match arena.get(h) {
                Some(ArenaPayload::List { items, .. }) => items
                    .last()
                    .cloned()
                    .unwrap_or(WideValue::Ref(0)),
                _ => return Err(VmError::TypeMismatch("Deque.getLast requires List/Deque")),
            };
            push!(val);
        }
        ExtPureOp::DequeRemoveLast => {
            let h = pop_ref_handle!("Deque.removeLast null");
            let val = match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    items.pop().unwrap_or(WideValue::Ref(0))
                }
                _ => return Err(VmError::TypeMismatch("Deque.removeLast requires List/Deque")),
            };
            push!(val);
        }
        ExtPureOp::ListReversed => {
            let h = pop_ref_handle!("List.reversed null");
            let mut rev = match arena.get(h) {
                Some(ArenaPayload::List { items, .. }) => items.clone(),
                _ => return Err(VmError::TypeMismatch("List.reversed requires List")),
            };
            rev.reverse();
            let nh = arena.alloc_list("java/util/ArrayList", rev)?;
            push!(WideValue::Ref(nh));
        }
        ExtPureOp::StackPush => {
            let elem = pop!();
            let h = pop_ref_handle!("Stack.push null");
            match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    if items.len() >= MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::ArenaExhausted("Stack.push cap"));
                    }
                    items.push(elem.clone());
                }
                _ => return Err(VmError::TypeMismatch("Stack.push requires Stack/List")),
            }
            push!(elem);
        }
        ExtPureOp::StackPop => {
            let h = pop_ref_handle!("Stack.pop null");
            let val = match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. }) => items.pop().ok_or_else(|| {
                    VmError::UncaughtException {
                        class: "java/util/EmptyStackException".to_string(),
                        message: None,
                    }
                })?,
                _ => return Err(VmError::TypeMismatch("Stack.pop requires Stack/List")),
            };
            push!(val);
        }
        ExtPureOp::StackPeek => {
            let h = pop_ref_handle!("Stack.peek null");
            let val = match arena.get(h) {
                Some(ArenaPayload::List { items, .. }) => items.last().cloned().ok_or_else(|| {
                    VmError::UncaughtException {
                        class: "java/util/EmptyStackException".to_string(),
                        message: None,
                    }
                })?,
                _ => return Err(VmError::TypeMismatch("Stack.peek requires Stack/List")),
            };
            push!(val);
        }
        ExtPureOp::StackEmpty => {
            let h = pop_ref_handle!("Stack.empty null");
            let empty = match arena.get(h) {
                Some(ArenaPayload::List { items, .. }) => items.is_empty(),
                _ => return Err(VmError::TypeMismatch("Stack.empty requires Stack/List")),
            };
            push!(WideValue::Int(i32::from(empty)));
        }
        ExtPureOp::StackSearch => {
            let target = pop!();
            let h = pop_ref_handle!("Stack.search null");
            let pos = match arena.get(h) {
                Some(ArenaPayload::List { items, .. }) => items
                    .iter()
                    .rev()
                    .position(|item| wide_values_equal(item, &target, arena))
                    .map_or(-1i32, |idx| (idx + 1) as i32),
                _ => return Err(VmError::TypeMismatch("Stack.search requires Stack/List")),
            };
            push!(WideValue::Int(pos));
        }
        ExtPureOp::UuidFromString => {
            let s = extract_char_sequence(&pop!(), arena)?;
            let (msb, lsb) = parse_uuid_string(&s)?;
            let h = arena.alloc_uuid(msb, lsb)?;
            push!(WideValue::Ref(h));
        }
        ExtPureOp::UuidNameUuidFromBytes => {
            let arr_h = pop_ref_handle!("UUID.nameUUIDFromBytes null");
            let raw: Vec<u8> = match arena.get(arr_h) {
                Some(ArenaPayload::Array { elements, .. }) => elements
                    .iter()
                    .map(|v| match v {
                        WideValue::Int(i) => *i as u8,
                        _ => 0,
                    })
                    .collect(),
                _ => return Err(VmError::TypeMismatch("UUID.nameUUIDFromBytes requires byte[]")),
            };
            let mut h1: u64 = 0xcbf29ce484222325;
            let mut h2: u64 = 0x84222325cbf29ce4;
            for b in raw {
                h1 = (h1 ^ u64::from(b)).wrapping_mul(0x100000001b3);
                h2 = (h2.rotate_left(7) ^ u64::from(b)).wrapping_mul(0x100000001b3);
            }
            let msb = ((h1 & 0xFFFF_FFFF_FFFF_0FFF) | 0x0000_0000_0000_3000) as i64;
            let lsb = ((h2 & 0x3FFF_FFFF_FFFF_FFFF) | 0x8000_0000_0000_0000) as i64;
            let h = arena.alloc_uuid(msb, lsb)?;
            push!(WideValue::Ref(h));
        }
        ExtPureOp::UuidRandomUuid => {
            // Deterministic hook-local v4 UUID keyed off arena slot count.
            let n = arena.slots.len() as u64 + 1;
            let msb = ((n.wrapping_mul(0x9E37_79B9_7F4A_7C15) & 0xFFFF_FFFF_FFFF_0FFF) | 0x4000) as i64;
            let lsb = ((n.wrapping_mul(0xBF58_476D_1CE4_E5B9) & 0x3FFF_FFFF_FFFF_FFFF) | 0x8000_0000_0000_0000) as i64;
            let h = arena.alloc_uuid(msb, lsb)?;
            push!(WideValue::Ref(h));
        }
        ExtPureOp::UuidGetMsb | ExtPureOp::UuidGetLsb => {
            let h = pop_ref_handle!("UUID bits on null");
            let v = match arena.get(h) {
                Some(ArenaPayload::Uuid { msb, lsb }) => {
                    if matches!(op, ExtPureOp::UuidGetMsb) {
                        *msb
                    } else {
                        *lsb
                    }
                }
                _ => return Err(VmError::TypeMismatch("expected UUID")),
            };
            push!(WideValue::Long(v));
        }
        ExtPureOp::UuidToString => {
            let h = pop_ref_handle!("UUID.toString on null");
            let s = match arena.get(h) {
                Some(ArenaPayload::Uuid { msb, lsb }) => format_uuid_bytes(*msb, *lsb),
                _ => return Err(VmError::TypeMismatch("expected UUID")),
            };
            push!(WideValue::Str(s));
        }
        ExtPureOp::UuidCompareTo => {
            let b_h = pop_ref_handle!("UUID.compareTo null arg");
            let a_h = pop_ref_handle!("UUID.compareTo null recv");
            let cmp = match (arena.get(a_h), arena.get(b_h)) {
                (
                    Some(ArenaPayload::Uuid { msb: m1, lsb: l1 }),
                    Some(ArenaPayload::Uuid { msb: m2, lsb: l2 }),
                ) => (*m1, *l1).cmp(&(*m2, *l2)) as i32,
                _ => return Err(VmError::TypeMismatch("UUID.compareTo requires UUIDs")),
            };
            push!(WideValue::Int(cmp));
        }
        ExtPureOp::ByteBufAllocate => {
            let cap = pop_int!();
            if cap < 0 || cap as usize > MAX_STRING_LEN {
                return Err(VmError::ArenaExhausted("ByteBuffer capacity cap"));
            }
            let h = arena.alloc(ArenaPayload::ByteBuf {
                class: "java/nio/ByteBuffer",
                bytes: vec![0u8; cap as usize],
                reader_idx: 0,
                writer_idx: cap as usize,
                big_endian: true,
            })?;
            push!(WideValue::Ref(h));
        }
        ExtPureOp::ByteBufWrap1 | ExtPureOp::ByteBufWrap3 => {
            let (off, len_opt) = if matches!(op, ExtPureOp::ByteBufWrap3) {
                let l = pop_int!();
                let o = pop_int!();
                (o, Some(l))
            } else {
                (0, None)
            };
            let arr_h = pop_ref_handle!("ByteBuffer.wrap null");
            let all: Vec<u8> = match arena.get(arr_h) {
                Some(ArenaPayload::Array { elements, .. }) => elements
                    .iter()
                    .map(|v| match v {
                        WideValue::Int(i) => *i as u8,
                        _ => 0,
                    })
                    .collect(),
                _ => return Err(VmError::TypeMismatch("ByteBuffer.wrap requires byte[]")),
            };
            let start = usize::try_from(off).map_err(|_| VmError::TypeMismatch("negative offset"))?;
            let end = match len_opt {
                Some(l) => start.saturating_add(usize::try_from(l).map_err(|_| VmError::TypeMismatch("negative len"))?),
                None => all.len(),
            };
            if end > all.len() {
                return Err(VmError::TypeMismatch("ByteBuffer.wrap bounds"));
            }
            let h = arena.alloc_byte_buf("java/nio/ByteBuffer", all[start..end].to_vec())?;
            push!(WideValue::Ref(h));
        }
        ExtPureOp::ByteBufOrderGet => {
            let h = pop_ref_handle!("ByteBuffer.order null");
            let be = match arena.get(h) {
                Some(ArenaPayload::ByteBuf { big_endian, .. }) => *big_endian,
                _ => return Err(VmError::TypeMismatch("expected ByteBuffer")),
            };
            let tok = arena.alloc_const_token(
                "java/nio/ByteOrder",
                if be { "BIG_ENDIAN" } else { "LITTLE_ENDIAN" },
            )?;
            push!(WideValue::Ref(tok));
        }
        ExtPureOp::ByteBufOrderSet => {
            let ord_h = pop_ref_handle!("ByteBuffer.order null order");
            let h = pop_ref_handle!("ByteBuffer.order null buf");
            let be = !matches!(
                arena.get(ord_h),
                Some(ArenaPayload::ConstToken { tag: "LITTLE_ENDIAN", .. })
            );
            match arena.get_mut(h) {
                Some(ArenaPayload::ByteBuf { big_endian, .. }) => *big_endian = be,
                _ => return Err(VmError::TypeMismatch("expected ByteBuffer")),
            }
            push!(WideValue::Ref(h));
        }
        ExtPureOp::ByteBufFlipOrClear(mode) => {
            let h = pop_ref_handle!("Buffer flip/clear/rewind null");
            match arena.get_mut(h) {
                Some(ArenaPayload::ByteBuf {
                    bytes,
                    reader_idx,
                    writer_idx,
                    ..
                }) => match mode {
                    0 => {
                        *writer_idx = *reader_idx;
                        *reader_idx = 0;
                    }
                    1 => {
                        *reader_idx = 0;
                        *writer_idx = bytes.len();
                    }
                    _ => *reader_idx = 0,
                },
                _ => return Err(VmError::TypeMismatch("expected ByteBuffer")),
            }
            push!(WideValue::Ref(h));
        }
        ExtPureOp::ByteBufRemaining => {
            let h = pop_ref_handle!("Buffer.remaining null");
            let rem = match arena.get(h) {
                Some(ArenaPayload::ByteBuf {
                    reader_idx,
                    writer_idx,
                    ..
                }) => writer_idx.saturating_sub(*reader_idx) as i32,
                _ => return Err(VmError::TypeMismatch("expected ByteBuffer")),
            };
            push!(WideValue::Int(rem));
        }
        ExtPureOp::ByteBufCapacity | ExtPureOp::ByteBufSize => {
            let h = pop_ref_handle!("Buffer.capacity null");
            let cap = match arena.get(h) {
                Some(ArenaPayload::ByteBuf { bytes, .. }) => bytes.len() as i32,
                _ => return Err(VmError::TypeMismatch("expected ByteBuffer")),
            };
            push!(WideValue::Int(cap));
        }
        ExtPureOp::ByteBufPositionGet => {
            let h = pop_ref_handle!("Buffer.position null");
            let pos = match arena.get(h) {
                Some(ArenaPayload::ByteBuf { reader_idx, .. }) => *reader_idx as i32,
                _ => return Err(VmError::TypeMismatch("expected ByteBuffer")),
            };
            push!(WideValue::Int(pos));
        }
        ExtPureOp::ByteBufPositionSet => {
            let p = pop_int!();
            let h = pop_ref_handle!("Buffer.position null");
            let pu = usize::try_from(p).map_err(|_| VmError::TypeMismatch("negative position"))?;
            match arena.get_mut(h) {
                Some(ArenaPayload::ByteBuf {
                    reader_idx,
                    writer_idx,
                    ..
                }) if pu <= *writer_idx => *reader_idx = pu,
                _ => return Err(VmError::TypeMismatch("Buffer.position out of bounds")),
            }
            push!(WideValue::Ref(h));
        }
        ExtPureOp::ByteBufLimitGet => {
            let h = pop_ref_handle!("Buffer.limit null");
            let lim = match arena.get(h) {
                Some(ArenaPayload::ByteBuf { writer_idx, .. }) => *writer_idx as i32,
                _ => return Err(VmError::TypeMismatch("expected ByteBuffer")),
            };
            push!(WideValue::Int(lim));
        }
        ExtPureOp::ByteBufLimitSet => {
            let l = pop_int!();
            let h = pop_ref_handle!("Buffer.limit null");
            let lu = usize::try_from(l).map_err(|_| VmError::TypeMismatch("negative limit"))?;
            match arena.get_mut(h) {
                Some(ArenaPayload::ByteBuf {
                    bytes,
                    reader_idx,
                    writer_idx,
                    ..
                }) if lu <= bytes.len() => {
                    *writer_idx = lu;
                    if *reader_idx > lu {
                        *reader_idx = lu;
                    }
                }
                _ => return Err(VmError::TypeMismatch("Buffer.limit out of bounds")),
            }
            push!(WideValue::Ref(h));
        }
        ExtPureOp::ByteBufToByteArray => {
            let h = pop_ref_handle!("ByteBuf.array null");
            let data = match arena.get(h) {
                Some(ArenaPayload::ByteBuf { bytes, .. }) => bytes.clone(),
                _ => return Err(VmError::TypeMismatch("expected ByteBuffer")),
            };
            if data.len() > MAX_ARENA_ARRAY_LEN {
                return Err(VmError::ArenaExhausted("ByteBuffer.array cap"));
            }
            let elems = data.into_iter().map(|b| WideValue::Int(i32::from(b as i8))).collect();
            let arr = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Byte,
                element_class: None,
                elements: elems,
            })?;
            push!(WideValue::Ref(arr));
        }
        ExtPureOp::ByteBufGetByte | ExtPureOp::ByteBufReadByte => {
            let h = pop_ref_handle!("ByteBuf.get null");
            let val = match arena.get_mut(h) {
                Some(ArenaPayload::ByteBuf {
                    bytes,
                    reader_idx,
                    writer_idx,
                    ..
                }) => {
                    if *reader_idx >= *writer_idx || *reader_idx >= bytes.len() {
                        if matches!(op, ExtPureOp::ByteBufReadByte) {
                            -1
                        } else {
                            return Err(VmError::TypeMismatch("ByteBuffer underflow"));
                        }
                    } else {
                        let b = bytes[*reader_idx];
                        *reader_idx += 1;
                        if matches!(op, ExtPureOp::ByteBufReadByte) {
                            i32::from(b)
                        } else {
                            i32::from(b as i8)
                        }
                    }
                }
                _ => return Err(VmError::TypeMismatch("expected ByteBuffer")),
            };
            push!(WideValue::Int(val));
        }
        ExtPureOp::ByteBufGetShort => {
            let h = pop_ref_handle!("ByteBuf.getShort null");
            let val = match arena.get_mut(h) {
                Some(ArenaPayload::ByteBuf {
                    bytes,
                    reader_idx,
                    writer_idx,
                    big_endian,
                    ..
                }) if *reader_idx + 2 <= (*writer_idx).min(bytes.len()) => {
                    let b = [bytes[*reader_idx], bytes[*reader_idx + 1]];
                    *reader_idx += 2;
                    i32::from(if *big_endian { i16::from_be_bytes(b) } else { i16::from_le_bytes(b) })
                }
                _ => return Err(VmError::TypeMismatch("ByteBuffer.getShort underflow")),
            };
            push!(WideValue::Int(val));
        }
        ExtPureOp::ByteBufGetInt | ExtPureOp::ByteBufGetFloat => {
            let h = pop_ref_handle!("ByteBuf.getInt null");
            let raw = match arena.get_mut(h) {
                Some(ArenaPayload::ByteBuf {
                    bytes,
                    reader_idx,
                    writer_idx,
                    big_endian,
                    ..
                }) if *reader_idx + 4 <= (*writer_idx).min(bytes.len()) => {
                    let b = [
                        bytes[*reader_idx],
                        bytes[*reader_idx + 1],
                        bytes[*reader_idx + 2],
                        bytes[*reader_idx + 3],
                    ];
                    *reader_idx += 4;
                    if *big_endian { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) }
                }
                _ => return Err(VmError::TypeMismatch("ByteBuffer.getInt underflow")),
            };
            if matches!(op, ExtPureOp::ByteBufGetFloat) {
                push!(WideValue::Float(f32::from_bits(raw)));
            } else {
                push!(WideValue::Int(raw as i32));
            }
        }
        ExtPureOp::ByteBufGetLong | ExtPureOp::ByteBufGetDouble => {
            let h = pop_ref_handle!("ByteBuf.getLong null");
            let raw = match arena.get_mut(h) {
                Some(ArenaPayload::ByteBuf {
                    bytes,
                    reader_idx,
                    writer_idx,
                    big_endian,
                    ..
                }) if *reader_idx + 8 <= (*writer_idx).min(bytes.len()) => {
                    let mut b = [0u8; 8];
                    b.copy_from_slice(&bytes[*reader_idx..*reader_idx + 8]);
                    *reader_idx += 8;
                    if *big_endian { u64::from_be_bytes(b) } else { u64::from_le_bytes(b) }
                }
                _ => return Err(VmError::TypeMismatch("ByteBuffer.getLong underflow")),
            };
            if matches!(op, ExtPureOp::ByteBufGetDouble) {
                push!(WideValue::Double(f64::from_bits(raw)));
            } else {
                push!(WideValue::Long(raw as i64));
            }
        }
        ExtPureOp::ByteBufGetBytes
        | ExtPureOp::ByteBufReadBytes1
        | ExtPureOp::ByteBufReadBytes3 => {
            let (off, req_len) = if matches!(op, ExtPureOp::ByteBufReadBytes3) {
                let l = pop_int!();
                let o = pop_int!();
                (o, Some(l))
            } else {
                (0, None)
            };
            let arr_h = pop_ref_handle!("ByteBuf.getBytes null dest");
            let h = pop_ref_handle!("ByteBuf.getBytes null buf");
            let arr_len = match arena.get(arr_h) {
                Some(ArenaPayload::Array { elements, .. }) => elements.len(),
                _ => return Err(VmError::TypeMismatch("requires byte[]")),
            };
            let start = usize::try_from(off).map_err(|_| VmError::TypeMismatch("negative off"))?;
            let want = match req_len {
                Some(l) => usize::try_from(l).map_err(|_| VmError::TypeMismatch("negative len"))?,
                None => arr_len,
            };
            if start.saturating_add(want) > arr_len {
                return Err(VmError::TypeMismatch("dest byte[] bounds"));
            }
            let copied: Vec<u8> = match arena.get_mut(h) {
                Some(ArenaPayload::ByteBuf {
                    bytes,
                    reader_idx,
                    writer_idx,
                    ..
                }) => {
                    let avail = (*writer_idx).min(bytes.len()).saturating_sub(*reader_idx);
                    let take = if matches!(op, ExtPureOp::ByteBufGetBytes) {
                        if avail < want {
                            return Err(VmError::TypeMismatch("ByteBuffer.get underflow"));
                        }
                        want
                    } else {
                        avail.min(want)
                    };
                    let slice = bytes[*reader_idx..*reader_idx + take].to_vec();
                    *reader_idx += take;
                    slice
                }
                _ => return Err(VmError::TypeMismatch("expected ByteBuffer")),
            };
            let n = copied.len();
            if let Some(ArenaPayload::Array { elements, .. }) = arena.get_mut(arr_h) {
                for (i, b) in copied.into_iter().enumerate() {
                    elements[start + i] = WideValue::Int(i32::from(b as i8));
                }
            }
            if matches!(op, ExtPureOp::ByteBufGetBytes) {
                push!(WideValue::Ref(h));
            } else {
                push!(WideValue::Int(if n == 0 && want > 0 { -1 } else { n as i32 }));
            }
        }
        ExtPureOp::ByteBufPutByte(ret_self) => {
            let v = pop_int!() as u8;
            let h = pop_ref_handle!("ByteBuf.put null");
            write_bytes_to_arena_buf(arena, h, &[v], ret_self)?;
            if ret_self {
                push!(WideValue::Ref(h));
            }
        }
        ExtPureOp::ByteBufPutShort(ret_self) => {
            let v = pop_int!() as i16;
            let h = pop_ref_handle!("ByteBuf.putShort null");
            let be = byte_buf_is_be(arena, h)?;
            let b = if be { v.to_be_bytes() } else { v.to_le_bytes() };
            write_bytes_to_arena_buf(arena, h, &b, ret_self)?;
            if ret_self {
                push!(WideValue::Ref(h));
            }
        }
        ExtPureOp::ByteBufPutInt(ret_self) => {
            let v = pop_int!();
            let h = pop_ref_handle!("ByteBuf.putInt null");
            let be = byte_buf_is_be(arena, h)?;
            let b = if be { v.to_be_bytes() } else { v.to_le_bytes() };
            write_bytes_to_arena_buf(arena, h, &b, ret_self)?;
            if ret_self {
                push!(WideValue::Ref(h));
            }
        }
        ExtPureOp::ByteBufPutLong(ret_self) => {
            let v = pop_long!();
            let h = pop_ref_handle!("ByteBuf.putLong null");
            let be = byte_buf_is_be(arena, h)?;
            let b = if be { v.to_be_bytes() } else { v.to_le_bytes() };
            write_bytes_to_arena_buf(arena, h, &b, ret_self)?;
            if ret_self {
                push!(WideValue::Ref(h));
            }
        }
        ExtPureOp::ByteBufPutFloat(ret_self) => {
            let v = pop_float!();
            let h = pop_ref_handle!("ByteBuf.putFloat null");
            let be = byte_buf_is_be(arena, h)?;
            let b = if be { v.to_be_bytes() } else { v.to_le_bytes() };
            write_bytes_to_arena_buf(arena, h, &b, ret_self)?;
            if ret_self {
                push!(WideValue::Ref(h));
            }
        }
        ExtPureOp::ByteBufPutDouble(ret_self) => {
            let v = pop_double!();
            let h = pop_ref_handle!("ByteBuf.putDouble null");
            let be = byte_buf_is_be(arena, h)?;
            let b = if be { v.to_be_bytes() } else { v.to_le_bytes() };
            write_bytes_to_arena_buf(arena, h, &b, ret_self)?;
            if ret_self {
                push!(WideValue::Ref(h));
            }
        }
        ExtPureOp::ByteBufPutBytes1(ret_self) | ExtPureOp::ByteBufPutBytes3(ret_self) => {
            let (off, len_opt) = if matches!(op, ExtPureOp::ByteBufPutBytes3(_)) {
                let l = pop_int!();
                let o = pop_int!();
                (o, Some(l))
            } else {
                (0, None)
            };
            let arr_h = pop_ref_handle!("ByteBuf.putBytes null src");
            let h = pop_ref_handle!("ByteBuf.putBytes null buf");
            let src: Vec<u8> = match arena.get(arr_h) {
                Some(ArenaPayload::Array { elements, .. }) => elements
                    .iter()
                    .map(|v| match v {
                        WideValue::Int(i) => *i as u8,
                        _ => 0,
                    })
                    .collect(),
                _ => return Err(VmError::TypeMismatch("requires byte[]")),
            };
            let start = usize::try_from(off).map_err(|_| VmError::TypeMismatch("negative off"))?;
            let end = match len_opt {
                Some(l) => start.saturating_add(usize::try_from(l).map_err(|_| VmError::TypeMismatch("negative len"))?),
                None => src.len(),
            };
            if end > src.len() {
                return Err(VmError::TypeMismatch("src byte[] bounds"));
            }
            write_bytes_to_arena_buf(arena, h, &src[start..end], ret_self)?;
            if ret_self {
                push!(WideValue::Ref(h));
            }
        }
        ExtPureOp::ByteBufCloseNoop => {
            let _h = pop_ref_handle!("stream close/flush null");
        }
        ExtPureOp::StringWriterWriteStr => {
            let s = extract_char_sequence(&pop!(), arena)?;
            let h = pop_ref_handle!("StringWriter.write null");
            match arena.get_mut(h) {
                Some(ArenaPayload::StringBuilder { buf }) => {
                    if buf.len() + s.len() > MAX_STRING_LEN {
                        return Err(VmError::StringTooLong {
                            len: buf.len() + s.len(),
                            max: MAX_STRING_LEN,
                        });
                    }
                    buf.push_str(&s);
                }
                _ => return Err(VmError::TypeMismatch("expected StringWriter")),
            }
        }
        ExtPureOp::StringWriterWriteChar => {
            let c = char::from_u32((pop_int!() as u16) as u32).unwrap_or('\u{FFFD}');
            let h = pop_ref_handle!("Writer.write(int) null");
            match arena.get_mut(h) {
                Some(ArenaPayload::StringBuilder { buf }) => {
                    if buf.len() + c.len_utf8() > MAX_STRING_LEN {
                        return Err(VmError::StringTooLong {
                            len: buf.len() + c.len_utf8(),
                            max: MAX_STRING_LEN,
                        });
                    }
                    buf.push(c);
                }
                _ => return Err(VmError::TypeMismatch("expected StringWriter")),
            }
        }
        ExtPureOp::StringWriterWriteSubstr => {
            let len = pop_int!();
            let off = pop_int!();
            let s = extract_char_sequence(&pop!(), arena)?;
            let h = pop_ref_handle!("Writer.write(String,int,int) null");
            let chars: Vec<char> = s.chars().collect();
            if off < 0 || len < 0 || (off as usize) + (len as usize) > chars.len() {
                return Err(VmError::TypeMismatch("Writer.write substring out of bounds"));
            }
            let slice: String = chars[off as usize..(off + len) as usize].iter().collect();
            match arena.get_mut(h) {
                Some(ArenaPayload::StringBuilder { buf }) => {
                    if buf.len() + slice.len() > MAX_STRING_LEN {
                        return Err(VmError::StringTooLong {
                            len: buf.len() + slice.len(),
                            max: MAX_STRING_LEN,
                        });
                    }
                    buf.push_str(&slice);
                }
                _ => return Err(VmError::TypeMismatch("expected StringWriter")),
            }
        }
        ExtPureOp::StringWriterAppendChar => {
            let c = char::from_u32((pop_int!() as u16) as u32).unwrap_or('\u{FFFD}');
            let h = pop_ref_handle!("Writer.append(char) null");
            match arena.get_mut(h) {
                Some(ArenaPayload::StringBuilder { buf }) => {
                    if buf.len() + c.len_utf8() > MAX_STRING_LEN {
                        return Err(VmError::StringTooLong {
                            len: buf.len() + c.len_utf8(),
                            max: MAX_STRING_LEN,
                        });
                    }
                    buf.push(c);
                }
                _ => return Err(VmError::TypeMismatch("expected StringWriter")),
            }
            push!(WideValue::Ref(h));
        }
        ExtPureOp::StringWriterAppendSeq => {
            let v = pop!();
            let s = match &v {
                WideValue::Ref(0) => "null".to_string(),
                _ => extract_char_sequence(&v, arena)?,
            };
            let h = pop_ref_handle!("Writer.append(CharSequence) null");
            match arena.get_mut(h) {
                Some(ArenaPayload::StringBuilder { buf }) => {
                    if buf.len() + s.len() > MAX_STRING_LEN {
                        return Err(VmError::StringTooLong {
                            len: buf.len() + s.len(),
                            max: MAX_STRING_LEN,
                        });
                    }
                    buf.push_str(&s);
                }
                _ => return Err(VmError::TypeMismatch("expected StringWriter")),
            }
            push!(WideValue::Ref(h));
        }
        ExtPureOp::StringWriterToString => {
            let h = pop_ref_handle!("StringWriter.toString null");
            let s = match arena.get(h) {
                Some(ArenaPayload::StringBuilder { buf }) => buf.clone(),
                _ => return Err(VmError::TypeMismatch("expected StringWriter")),
            };
            push!(WideValue::Str(s));
        }
        ExtPureOp::CharsetName => {
            let h = pop_ref_handle!("Charset.name null");
            let name = match arena.get(h) {
                Some(ArenaPayload::ConstToken { tag, .. }) => (*tag).to_string(),
                _ => "UTF-8".to_string(),
            };
            push!(WideValue::Str(name));
        }
        ExtPureOp::AtomicGetInt => {
            let h = pop_ref_handle!("AtomicInteger.get null");
            let v = match arena.get(h) {
                Some(ArenaPayload::Atomic { value: WideValue::Int(i), .. }) => *i,
                _ => return Err(VmError::TypeMismatch("expected AtomicInteger")),
            };
            push!(WideValue::Int(v));
        }
        ExtPureOp::AtomicSetInt => {
            let v = pop_int!();
            let h = pop_ref_handle!("AtomicInteger.set null");
            match arena.get_mut(h) {
                Some(ArenaPayload::Atomic { value, .. }) => *value = WideValue::Int(v),
                _ => return Err(VmError::TypeMismatch("expected AtomicInteger")),
            }
        }
        ExtPureOp::AtomicGetAndSetInt => {
            let nv = pop_int!();
            let h = pop_ref_handle!("AtomicInteger.getAndSet null");
            let old = match arena.get_mut(h) {
                Some(ArenaPayload::Atomic { value: WideValue::Int(i), .. }) => {
                    let prev = *i;
                    *i = nv;
                    prev
                }
                _ => return Err(VmError::TypeMismatch("expected AtomicInteger")),
            };
            push!(WideValue::Int(old));
        }
        ExtPureOp::AtomicCompareAndSetInt => {
            let update = pop_int!();
            let expect = pop_int!();
            let h = pop_ref_handle!("AtomicInteger.compareAndSet null");
            let ok = match arena.get_mut(h) {
                Some(ArenaPayload::Atomic { value: WideValue::Int(i), .. }) => {
                    if *i == expect {
                        *i = update;
                        1
                    } else {
                        0
                    }
                }
                _ => return Err(VmError::TypeMismatch("expected AtomicInteger")),
            };
            push!(WideValue::Int(ok));
        }
        ExtPureOp::AtomicAddAndGetInt(ret_new) => {
            let delta = pop_int!();
            let h = pop_ref_handle!("AtomicInteger.addAndGet null");
            let res = match arena.get_mut(h) {
                Some(ArenaPayload::Atomic { value: WideValue::Int(i), .. }) => {
                    let prev = *i;
                    *i = prev.wrapping_add(delta);
                    if ret_new { *i } else { prev }
                }
                _ => return Err(VmError::TypeMismatch("expected AtomicInteger")),
            };
            push!(WideValue::Int(res));
        }
        ExtPureOp::AtomicIncInt(ret_new, delta) => {
            let h = pop_ref_handle!("AtomicInteger.inc null");
            let res = match arena.get_mut(h) {
                Some(ArenaPayload::Atomic { value: WideValue::Int(i), .. }) => {
                    let prev = *i;
                    *i = prev.wrapping_add(delta);
                    if ret_new { *i } else { prev }
                }
                _ => return Err(VmError::TypeMismatch("expected AtomicInteger")),
            };
            push!(WideValue::Int(res));
        }
        ExtPureOp::AtomicGetLong => {
            let h = pop_ref_handle!("AtomicLong.get null");
            let v = match arena.get(h) {
                Some(ArenaPayload::Atomic { value: WideValue::Long(l), .. }) => *l,
                _ => return Err(VmError::TypeMismatch("expected AtomicLong")),
            };
            push!(WideValue::Long(v));
        }
        ExtPureOp::AtomicSetLong => {
            let v = pop_long!();
            let h = pop_ref_handle!("AtomicLong.set null");
            match arena.get_mut(h) {
                Some(ArenaPayload::Atomic { value, .. }) => *value = WideValue::Long(v),
                _ => return Err(VmError::TypeMismatch("expected AtomicLong")),
            }
        }
        ExtPureOp::AtomicGetAndSetLong => {
            let nv = pop_long!();
            let h = pop_ref_handle!("AtomicLong.getAndSet null");
            let old = match arena.get_mut(h) {
                Some(ArenaPayload::Atomic { value: WideValue::Long(l), .. }) => {
                    let prev = *l;
                    *l = nv;
                    prev
                }
                _ => return Err(VmError::TypeMismatch("expected AtomicLong")),
            };
            push!(WideValue::Long(old));
        }
        ExtPureOp::AtomicCompareAndSetLong => {
            let update = pop_long!();
            let expect = pop_long!();
            let h = pop_ref_handle!("AtomicLong.compareAndSet null");
            let ok = match arena.get_mut(h) {
                Some(ArenaPayload::Atomic { value: WideValue::Long(l), .. }) => {
                    if *l == expect {
                        *l = update;
                        1
                    } else {
                        0
                    }
                }
                _ => return Err(VmError::TypeMismatch("expected AtomicLong")),
            };
            push!(WideValue::Int(ok));
        }
        ExtPureOp::AtomicAddAndGetLong(ret_new) => {
            let delta = pop_long!();
            let h = pop_ref_handle!("AtomicLong.addAndGet null");
            let res = match arena.get_mut(h) {
                Some(ArenaPayload::Atomic { value: WideValue::Long(l), .. }) => {
                    let prev = *l;
                    *l = prev.wrapping_add(delta);
                    if ret_new { *l } else { prev }
                }
                _ => return Err(VmError::TypeMismatch("expected AtomicLong")),
            };
            push!(WideValue::Long(res));
        }
        ExtPureOp::AtomicIncLong(ret_new, delta) => {
            let h = pop_ref_handle!("AtomicLong.inc null");
            let res = match arena.get_mut(h) {
                Some(ArenaPayload::Atomic { value: WideValue::Long(l), .. }) => {
                    let prev = *l;
                    *l = prev.wrapping_add(delta);
                    if ret_new { *l } else { prev }
                }
                _ => return Err(VmError::TypeMismatch("expected AtomicLong")),
            };
            push!(WideValue::Long(res));
        }
        ExtPureOp::AtomicGetBool => {
            let h = pop_ref_handle!("AtomicBoolean.get null");
            let v = match arena.get(h) {
                Some(ArenaPayload::Atomic { value: WideValue::Int(i), .. }) => i32::from(*i != 0),
                _ => return Err(VmError::TypeMismatch("expected AtomicBoolean")),
            };
            push!(WideValue::Int(v));
        }
        ExtPureOp::AtomicSetBool => {
            let v = i32::from(pop_int!() != 0);
            let h = pop_ref_handle!("AtomicBoolean.set null");
            match arena.get_mut(h) {
                Some(ArenaPayload::Atomic { value, .. }) => *value = WideValue::Int(v),
                _ => return Err(VmError::TypeMismatch("expected AtomicBoolean")),
            }
        }
        ExtPureOp::AtomicGetAndSetBool => {
            let nv = i32::from(pop_int!() != 0);
            let h = pop_ref_handle!("AtomicBoolean.getAndSet null");
            let old = match arena.get_mut(h) {
                Some(ArenaPayload::Atomic { value: WideValue::Int(i), .. }) => {
                    let prev = i32::from(*i != 0);
                    *i = nv;
                    prev
                }
                _ => return Err(VmError::TypeMismatch("expected AtomicBoolean")),
            };
            push!(WideValue::Int(old));
        }
        ExtPureOp::AtomicCompareAndSetBool => {
            let update = i32::from(pop_int!() != 0);
            let expect = i32::from(pop_int!() != 0);
            let h = pop_ref_handle!("AtomicBoolean.compareAndSet null");
            let ok = match arena.get_mut(h) {
                Some(ArenaPayload::Atomic { value: WideValue::Int(i), .. }) => {
                    if i32::from(*i != 0) == expect {
                        *i = update;
                        1
                    } else {
                        0
                    }
                }
                _ => return Err(VmError::TypeMismatch("expected AtomicBoolean")),
            };
            push!(WideValue::Int(ok));
        }
        ExtPureOp::AtomicGetRef => {
            let h = pop_ref_handle!("AtomicReference.get null");
            let v = match arena.get(h) {
                Some(ArenaPayload::Atomic { value, .. }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("expected AtomicReference")),
            };
            push!(v);
        }
        ExtPureOp::AtomicSetRef => {
            let nv = pop!();
            let h = pop_ref_handle!("AtomicReference.set null");
            match arena.get_mut(h) {
                Some(ArenaPayload::Atomic { value, .. }) => *value = nv,
                _ => return Err(VmError::TypeMismatch("expected AtomicReference")),
            }
        }
        ExtPureOp::AtomicGetAndSetRef => {
            let nv = pop!();
            let h = pop_ref_handle!("AtomicReference.getAndSet null");
            let old = match arena.get_mut(h) {
                Some(ArenaPayload::Atomic { value, .. }) => std::mem::replace(value, nv),
                _ => return Err(VmError::TypeMismatch("expected AtomicReference")),
            };
            push!(old);
        }
        ExtPureOp::AtomicCompareAndSetRef => {
            let update = pop!();
            let expect = pop!();
            let h = pop_ref_handle!("AtomicReference.compareAndSet null");
            let eq = match arena.get(h) {
                Some(ArenaPayload::Atomic { value, .. }) => value == &expect,
                _ => return Err(VmError::TypeMismatch("expected AtomicReference")),
            };
            if eq {
                if let Some(ArenaPayload::Atomic { value, .. }) = arena.get_mut(h) {
                    *value = update;
                }
                push!(WideValue::Int(1));
            } else {
                push!(WideValue::Int(0));
            }
        }
        ExtPureOp::BitSetSet1 | ExtPureOp::BitSetSet2 => {
            let val = if matches!(op, ExtPureOp::BitSetSet2) {
                pop_int!() != 0
            } else {
                true
            };
            let idx = pop_int!();
            let h = pop_ref_handle!("BitSet.set null");
            if !(0..4096).contains(&idx) {
                return Err(VmError::ArenaExhausted("BitSet index cap (0..4096)"));
            }
            let (word, bit) = ((idx as usize) / 64, (idx as usize) % 64);
            match arena.get_mut(h) {
                Some(ArenaPayload::BitSet { bits }) => {
                    if word >= bits.len() {
                        bits.resize(word + 1, 0);
                    }
                    if val {
                        bits[word] |= 1u64 << bit;
                    } else {
                        bits[word] &= !(1u64 << bit);
                    }
                }
                _ => return Err(VmError::TypeMismatch("expected BitSet")),
            }
        }
        ExtPureOp::BitSetClear0 => {
            let h = pop_ref_handle!("BitSet.clear null");
            match arena.get_mut(h) {
                Some(ArenaPayload::BitSet { bits }) => bits.clear(),
                _ => return Err(VmError::TypeMismatch("expected BitSet")),
            }
        }
        ExtPureOp::BitSetClear1 | ExtPureOp::BitSetFlip1 => {
            let idx = pop_int!();
            let h = pop_ref_handle!("BitSet.clear/flip null");
            if !(0..4096).contains(&idx) {
                return Err(VmError::ArenaExhausted("BitSet index cap"));
            }
            let (word, bit) = ((idx as usize) / 64, (idx as usize) % 64);
            match arena.get_mut(h) {
                Some(ArenaPayload::BitSet { bits }) => {
                    if matches!(op, ExtPureOp::BitSetFlip1) {
                        if word >= bits.len() {
                            bits.resize(word + 1, 0);
                        }
                        bits[word] ^= 1u64 << bit;
                    } else if word < bits.len() {
                        bits[word] &= !(1u64 << bit);
                    }
                }
                _ => return Err(VmError::TypeMismatch("expected BitSet")),
            }
        }
        ExtPureOp::BitSetGet1 => {
            let idx = pop_int!();
            let h = pop_ref_handle!("BitSet.get null");
            if idx < 0 {
                return Err(VmError::TypeMismatch("BitSet negative index"));
            }
            let (word, bit) = ((idx as usize) / 64, (idx as usize) % 64);
            let set = match arena.get(h) {
                Some(ArenaPayload::BitSet { bits }) => {
                    bits.get(word).is_some_and(|w| (w >> bit) & 1 != 0)
                }
                _ => return Err(VmError::TypeMismatch("expected BitSet")),
            };
            push!(WideValue::Int(i32::from(set)));
        }
        ExtPureOp::BitSetCardinality => {
            let h = pop_ref_handle!("BitSet.cardinality null");
            let count: i32 = match arena.get(h) {
                Some(ArenaPayload::BitSet { bits }) => {
                    bits.iter().map(|w| w.count_ones() as i32).sum()
                }
                _ => return Err(VmError::TypeMismatch("expected BitSet")),
            };
            push!(WideValue::Int(count));
        }
        ExtPureOp::BitSetLength => {
            let h = pop_ref_handle!("BitSet.length null");
            let len: i32 = match arena.get(h) {
                Some(ArenaPayload::BitSet { bits }) => bits
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(_, w)| **w != 0)
                    .map(|(i, w)| (i * 64 + (64 - w.leading_zeros() as usize)) as i32)
                    .unwrap_or(0),
                _ => return Err(VmError::TypeMismatch("expected BitSet")),
            };
            push!(WideValue::Int(len));
        }
        ExtPureOp::BitSetIsEmpty => {
            let h = pop_ref_handle!("BitSet.isEmpty null");
            let empty = match arena.get(h) {
                Some(ArenaPayload::BitSet { bits }) => bits.iter().all(|&w| w == 0),
                _ => return Err(VmError::TypeMismatch("expected BitSet")),
            };
            push!(WideValue::Int(i32::from(empty)));
        }
        ExtPureOp::BitSetBitwise(mode) => {
            let other_h = pop_ref_handle!("BitSet bitwise null arg");
            let h = pop_ref_handle!("BitSet bitwise null recv");
            let other_bits = match arena.get(other_h) {
                Some(ArenaPayload::BitSet { bits }) => bits.clone(),
                _ => return Err(VmError::TypeMismatch("expected BitSet")),
            };
            match arena.get_mut(h) {
                Some(ArenaPayload::BitSet { bits }) => {
                    let n = bits.len().max(other_bits.len());
                    bits.resize(n, 0);
                    for (i, slot) in bits.iter_mut().enumerate().take(n) {
                        let o = *other_bits.get(i).unwrap_or(&0);
                        match mode {
                            0 => *slot &= o,
                            1 => *slot |= o,
                            2 => *slot ^= o,
                            _ => *slot &= !o,
                        }
                    }
                }
                _ => return Err(VmError::TypeMismatch("expected BitSet")),
            }
        }
        ExtPureOp::BitSetNextSetBit => {
            let from = pop_int!();
            let h = pop_ref_handle!("BitSet.nextSetBit null");
            if from < 0 {
                return Err(VmError::TypeMismatch("BitSet negative fromIndex"));
            }
            let res = match arena.get(h) {
                Some(ArenaPayload::BitSet { bits }) => {
                    let mut ans = -1i32;
                    let total = bits.len() * 64;
                    for idx in (from as usize)..total {
                        if (bits[idx / 64] >> (idx % 64)) & 1 != 0 {
                            ans = idx as i32;
                            break;
                        }
                    }
                    ans
                }
                _ => return Err(VmError::TypeMismatch("expected BitSet")),
            };
            push!(WideValue::Int(res));
        }
        ExtPureOp::BitSetToLongArray => {
            let h = pop_ref_handle!("BitSet.toLongArray null");
            let mut words = match arena.get(h) {
                Some(ArenaPayload::BitSet { bits }) => bits.clone(),
                _ => return Err(VmError::TypeMismatch("expected BitSet")),
            };
            while words.last() == Some(&0) {
                words.pop();
            }
            let elems = words.into_iter().map(|w| WideValue::Long(w as i64)).collect();
            let arr = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Long,
                element_class: None,
                elements: elems,
            })?;
            push!(WideValue::Ref(arr));
        }
        ExtPureOp::BitSetValueOfLongArray => {
            let arr_h = pop_ref_handle!("BitSet.valueOf null");
            let words: Vec<u64> = match arena.get(arr_h) {
                Some(ArenaPayload::Array { elements, .. }) => elements
                    .iter()
                    .take(64)
                    .map(|v| match v {
                        WideValue::Long(l) => *l as u64,
                        _ => 0,
                    })
                    .collect(),
                _ => return Err(VmError::TypeMismatch("BitSet.valueOf requires long[]")),
            };
            let h = arena.alloc(ArenaPayload::BitSet { bits: words })?;
            push!(WideValue::Ref(h));
        }
        ExtPureOp::PatternCompile1 | ExtPureOp::PatternCompile2 => {
            if matches!(op, ExtPureOp::PatternCompile2) {
                let _flags = pop_int!();
            }
            let regex = extract_char_sequence(&pop!(), arena)?;
            let h = arena.alloc(ArenaPayload::Pattern { regex })?;
            push!(WideValue::Ref(h));
        }
        ExtPureOp::PatternQuote => {
            let s = extract_char_sequence(&pop!(), arena)?;
            push!(WideValue::Str(format!("\\Q{s}\\E")));
        }
        ExtPureOp::PatternMatches => {
            let text = extract_char_sequence(&pop!(), arena)?;
            let pat = unescape_literal_pattern(&extract_char_sequence(&pop!(), arena)?);
            push!(WideValue::Int(i32::from(text == pat || pat == ".*")));
        }
        ExtPureOp::PatternMatcher => {
            let text = extract_char_sequence(&pop!(), arena)?;
            let h = pop_ref_handle!("Pattern.matcher null");
            let regex = match arena.get(h) {
                Some(ArenaPayload::Pattern { regex }) => regex.clone(),
                _ => return Err(VmError::TypeMismatch("expected Pattern")),
            };
            let mh = arena.alloc(ArenaPayload::Matcher {
                regex,
                text,
                pos: 0,
                last_start: -1,
                last_end: -1,
            })?;
            push!(WideValue::Ref(mh));
        }
        ExtPureOp::PatternSplit => {
            let text = extract_char_sequence(&pop!(), arena)?;
            let h = pop_ref_handle!("Pattern.split null");
            let pat = match arena.get(h) {
                Some(ArenaPayload::Pattern { regex }) => unescape_literal_pattern(regex),
                _ => return Err(VmError::TypeMismatch("expected Pattern")),
            };
            let parts: Vec<WideValue> = if pat.is_empty() {
                text.chars().map(|c| WideValue::Str(c.to_string())).collect()
            } else {
                text.split(pat.as_str())
                    .map(|s| WideValue::Str(s.to_string()))
                    .collect()
            };
            if parts.len() > MAX_ARENA_ARRAY_LEN {
                return Err(VmError::ArenaExhausted("Pattern.split cap"));
            }
            let arr = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Ref,
                element_class: Some("java/lang/String".to_string()),
                elements: parts,
            })?;
            push!(WideValue::Ref(arr));
        }
        ExtPureOp::PatternPattern => {
            let h = pop_ref_handle!("Pattern.pattern null");
            let s = match arena.get(h) {
                Some(ArenaPayload::Pattern { regex }) => regex.clone(),
                _ => return Err(VmError::TypeMismatch("expected Pattern")),
            };
            push!(WideValue::Str(s));
        }
        ExtPureOp::MatcherMatches => {
            let h = pop_ref_handle!("Matcher.matches null");
            let matched = match arena.get_mut(h) {
                Some(ArenaPayload::Matcher {
                    regex,
                    text,
                    last_start,
                    last_end,
                    ..
                }) => {
                    let pat = unescape_literal_pattern(regex);
                    if *text == pat || pat == ".*" {
                        *last_start = 0;
                        *last_end = text.len() as i32;
                        true
                    } else {
                        false
                    }
                }
                _ => return Err(VmError::TypeMismatch("expected Matcher")),
            };
            push!(WideValue::Int(i32::from(matched)));
        }
        ExtPureOp::MatcherFind => {
            let h = pop_ref_handle!("Matcher.find null");
            let found = match arena.get_mut(h) {
                Some(ArenaPayload::Matcher {
                    regex,
                    text,
                    pos,
                    last_start,
                    last_end,
                }) => {
                    let pat = unescape_literal_pattern(regex);
                    if *pos <= text.len() {
                        if let Some(rel) = text[*pos..].find(pat.as_str()) {
                            let s = *pos + rel;
                            let e = s + pat.len();
                            *last_start = s as i32;
                            *last_end = e as i32;
                            *pos = if pat.is_empty() { e + 1 } else { e };
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
                _ => return Err(VmError::TypeMismatch("expected Matcher")),
            };
            push!(WideValue::Int(i32::from(found)));
        }
        ExtPureOp::MatcherReplaceAll | ExtPureOp::MatcherReplaceFirst => {
            let repl = extract_char_sequence(&pop!(), arena)?;
            let h = pop_ref_handle!("Matcher.replace null");
            let out = match arena.get(h) {
                Some(ArenaPayload::Matcher { regex, text, .. }) => {
                    let pat = unescape_literal_pattern(regex);
                    if matches!(op, ExtPureOp::MatcherReplaceAll) {
                        text.replace(pat.as_str(), repl.as_str())
                    } else {
                        text.replacen(pat.as_str(), repl.as_str(), 1)
                    }
                }
                _ => return Err(VmError::TypeMismatch("expected Matcher")),
            };
            if out.len() > MAX_STRING_LEN {
                return Err(VmError::StringTooLong {
                    len: out.len(),
                    max: MAX_STRING_LEN,
                });
            }
            push!(WideValue::Str(out));
        }
        ExtPureOp::MatcherGroup0 | ExtPureOp::MatcherGroup1 => {
            if matches!(op, ExtPureOp::MatcherGroup1) {
                let _g = pop_int!();
            }
            let h = pop_ref_handle!("Matcher.group null");
            let out = match arena.get(h) {
                Some(ArenaPayload::Matcher {
                    text,
                    last_start,
                    last_end,
                    ..
                }) if *last_start >= 0 && (*last_end as usize) <= text.len() => {
                    text[*last_start as usize..*last_end as usize].to_string()
                }
                _ => return Err(VmError::TypeMismatch("Matcher has no active match")),
            };
            push!(WideValue::Str(out));
        }
        ExtPureOp::MatcherStart | ExtPureOp::MatcherEnd => {
            let h = pop_ref_handle!("Matcher.start/end null");
            let idx = match arena.get(h) {
                Some(ArenaPayload::Matcher {
                    last_start,
                    last_end,
                    ..
                }) => {
                    if matches!(op, ExtPureOp::MatcherStart) {
                        *last_start
                    } else {
                        *last_end
                    }
                }
                _ => return Err(VmError::TypeMismatch("expected Matcher")),
            };
            push!(WideValue::Int(idx));
        }
        ExtPureOp::StringJoinerAdd => {
            let part = extract_char_sequence(&pop!(), arena)?;
            let h = pop_ref_handle!("StringJoiner.add null");
            match arena.get_mut(h) {
                Some(ArenaPayload::StringJoiner { parts, .. }) => {
                    if parts.len() >= MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::ArenaExhausted("StringJoiner cap"));
                    }
                    parts.push(part);
                }
                _ => return Err(VmError::TypeMismatch("expected StringJoiner")),
            }
            push!(WideValue::Ref(h));
        }
        ExtPureOp::StringJoinerMerge => {
            let other_h = pop_ref_handle!("StringJoiner.merge null arg");
            let h = pop_ref_handle!("StringJoiner.merge null recv");
            let joined = match arena.get(other_h) {
                Some(ArenaPayload::StringJoiner {
                    delimiter, parts, ..
                }) if !parts.is_empty() => Some(parts.join(delimiter)),
                Some(ArenaPayload::StringJoiner { .. }) => None,
                _ => return Err(VmError::TypeMismatch("expected StringJoiner")),
            };
            if let Some(j) = joined {
                if let Some(ArenaPayload::StringJoiner { parts, .. }) = arena.get_mut(h) {
                    parts.push(j);
                }
            }
            push!(WideValue::Ref(h));
        }
        ExtPureOp::StringJoinerSetEmptyValue => {
            let ev = extract_char_sequence(&pop!(), arena)?;
            let h = pop_ref_handle!("StringJoiner.setEmptyValue null");
            match arena.get_mut(h) {
                Some(ArenaPayload::StringJoiner { empty_value, .. }) => *empty_value = Some(ev),
                _ => return Err(VmError::TypeMismatch("expected StringJoiner")),
            }
            push!(WideValue::Ref(h));
        }
        ExtPureOp::StringJoinerLength | ExtPureOp::StringJoinerToString => {
            let h = pop_ref_handle!("StringJoiner null");
            let out = match arena.get(h) {
                Some(ArenaPayload::StringJoiner {
                    delimiter,
                    prefix,
                    suffix,
                    parts,
                    empty_value,
                }) => {
                    if parts.is_empty() {
                        empty_value
                            .clone()
                            .unwrap_or_else(|| format!("{prefix}{suffix}"))
                    } else {
                        format!("{prefix}{}{suffix}", parts.join(delimiter))
                    }
                }
                _ => return Err(VmError::TypeMismatch("expected StringJoiner")),
            };
            if matches!(op, ExtPureOp::StringJoinerLength) {
                push!(WideValue::Int(out.len() as i32));
            } else {
                push!(WideValue::Str(out));
            }
        }
        ExtPureOp::Base64GetEncoder => {
            let h = arena.alloc_const_token("java/util/Base64$Encoder", "ENCODER")?;
            push!(WideValue::Ref(h));
        }
        ExtPureOp::Base64GetDecoder => {
            let h = arena.alloc_const_token("java/util/Base64$Decoder", "DECODER")?;
            push!(WideValue::Ref(h));
        }
        ExtPureOp::Base64Encode | ExtPureOp::Base64EncodeToString => {
            let arr_h = pop_ref_handle!("Base64.encode null");
            let _enc = pop_ref_handle!("Base64.encode null encoder");
            let src: Vec<u8> = match arena.get(arr_h) {
                Some(ArenaPayload::Array { elements, .. }) => elements
                    .iter()
                    .map(|v| match v {
                        WideValue::Int(i) => *i as u8,
                        _ => 0,
                    })
                    .collect(),
                _ => return Err(VmError::TypeMismatch("Base64.encode requires byte[]")),
            };
            let encoded = simple_base64_encode(&src);
            if matches!(op, ExtPureOp::Base64EncodeToString) {
                push!(WideValue::Str(encoded));
            } else {
                let elems = encoded
                    .as_bytes()
                    .iter()
                    .map(|&b| WideValue::Int(i32::from(b as i8)))
                    .collect();
                let arr = arena.alloc(ArenaPayload::Array {
                    kind: ArrayKind::Byte,
                    element_class: None,
                    elements: elems,
                })?;
                push!(WideValue::Ref(arr));
            }
        }
        ExtPureOp::Base64DecodeBytes | ExtPureOp::Base64DecodeString => {
            let raw_in: Vec<u8> = if matches!(op, ExtPureOp::Base64DecodeString) {
                extract_char_sequence(&pop!(), arena)?.into_bytes()
            } else {
                let arr_h = pop_ref_handle!("Base64.decode null");
                match arena.get(arr_h) {
                    Some(ArenaPayload::Array { elements, .. }) => elements
                        .iter()
                        .map(|v| match v {
                            WideValue::Int(i) => *i as u8,
                            _ => 0,
                        })
                        .collect(),
                    _ => return Err(VmError::TypeMismatch("Base64.decode requires byte[]")),
                }
            };
            let _dec = pop_ref_handle!("Base64.decode null decoder");
            let decoded = simple_base64_decode(&raw_in)?;
            if decoded.len() > MAX_ARENA_ARRAY_LEN {
                return Err(VmError::ArenaExhausted("Base64.decode cap"));
            }
            let elems = decoded
                .into_iter()
                .map(|b| WideValue::Int(i32::from(b as i8)))
                .collect();
            let arr = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Byte,
                element_class: None,
                elements: elems,
            })?;
            push!(WideValue::Ref(arr));
        }
        ExtPureOp::BigNumValueOfLong(cls) => {
            let v = pop_long!();
            let h = arena.alloc(ArenaPayload::BigNum {
                class: cls,
                value: v.to_string(),
            })?;
            push!(WideValue::Ref(h));
        }
        ExtPureOp::BigNumValueOfDouble => {
            let v = pop_double!();
            let h = arena.alloc(ArenaPayload::BigNum {
                class: "java/math/BigDecimal",
                value: v.to_string(),
            })?;
            push!(WideValue::Ref(h));
        }
        ExtPureOp::BigNumArith(mode) => {
            let b_h = pop_ref_handle!("BigNum arith null arg");
            let a_h = pop_ref_handle!("BigNum arith null recv");
            let (cls, av, bv) = match (arena.get(a_h), arena.get(b_h)) {
                (
                    Some(ArenaPayload::BigNum { class: c, value: a }),
                    Some(ArenaPayload::BigNum { value: b, .. }),
                ) => (*c, a.clone(), b.clone()),
                _ => return Err(VmError::TypeMismatch("expected BigInteger/BigDecimal")),
            };
            let out = if cls == "java/math/BigInteger" {
                let x = av.parse::<i128>().unwrap_or(0);
                let y = bv.parse::<i128>().unwrap_or(0);
                let r = match mode {
                    0 => x.wrapping_add(y),
                    1 => x.wrapping_sub(y),
                    2 => x.wrapping_mul(y),
                    3 => {
                        if y == 0 {
                            return Err(VmError::ArithmeticDivByZero);
                        }
                        x / y
                    }
                    4 => {
                        if y == 0 {
                            return Err(VmError::ArithmeticDivByZero);
                        }
                        x % y
                    }
                    5 => x & y,
                    6 => x | y,
                    7 => x ^ y,
                    8 => x.min(y),
                    _ => x.max(y),
                };
                r.to_string()
            } else {
                let x = av.parse::<f64>().unwrap_or(0.0);
                let y = bv.parse::<f64>().unwrap_or(0.0);
                let r = match mode {
                    0 => x + y,
                    1 => x - y,
                    2 => x * y,
                    3 => x / y,
                    4 => x % y,
                    8 => x.min(y),
                    _ => x.max(y),
                };
                r.to_string()
            };
            let h = arena.alloc(ArenaPayload::BigNum { class: cls, value: out })?;
            push!(WideValue::Ref(h));
        }
        ExtPureOp::BigNumUnary(mode) => {
            let h = pop_ref_handle!("BigNum unary null");
            let (cls, av) = match arena.get(h) {
                Some(ArenaPayload::BigNum { class: c, value: a }) => (*c, a.clone()),
                _ => return Err(VmError::TypeMismatch("expected BigNum")),
            };
            let out = if cls == "java/math/BigInteger" {
                let x = av.parse::<i128>().unwrap_or(0);
                (if mode == 0 { x.wrapping_neg() } else { x.abs() }).to_string()
            } else {
                let x = av.parse::<f64>().unwrap_or(0.0);
                (if mode == 0 { -x } else { x.abs() }).to_string()
            };
            let nh = arena.alloc(ArenaPayload::BigNum { class: cls, value: out })?;
            push!(WideValue::Ref(nh));
        }
        ExtPureOp::BigNumShift(left) => {
            let n = pop_int!().clamp(-127, 127);
            let h = pop_ref_handle!("BigInteger shift null");
            let av = match arena.get(h) {
                Some(ArenaPayload::BigNum { value, .. }) => value.parse::<i128>().unwrap_or(0),
                _ => return Err(VmError::TypeMismatch("expected BigInteger")),
            };
            let shift = if left { n } else { -n };
            let r = if shift >= 0 {
                av.wrapping_shl(shift as u32)
            } else {
                av.wrapping_shr((-shift) as u32)
            };
            let nh = arena.alloc(ArenaPayload::BigNum {
                class: "java/math/BigInteger",
                value: r.to_string(),
            })?;
            push!(WideValue::Ref(nh));
        }
        ExtPureOp::BigNumCompareTo => {
            let b_h = pop_ref_handle!("BigNum.compareTo null");
            let a_h = pop_ref_handle!("BigNum.compareTo null");
            let cmp = match (arena.get(a_h), arena.get(b_h)) {
                (
                    Some(ArenaPayload::BigNum { class: c, value: a }),
                    Some(ArenaPayload::BigNum { value: b, .. }),
                ) => {
                    if *c == "java/math/BigInteger" {
                        a.parse::<i128>().unwrap_or(0).cmp(&b.parse::<i128>().unwrap_or(0)) as i32
                    } else {
                        a.parse::<f64>().unwrap_or(0.0).total_cmp(&b.parse::<f64>().unwrap_or(0.0))
                            as i32
                    }
                }
                _ => return Err(VmError::TypeMismatch("expected BigNum")),
            };
            push!(WideValue::Int(cmp));
        }
        ExtPureOp::BigNumToString => {
            let h = pop_ref_handle!("BigNum.toString null");
            let s = match arena.get(h) {
                Some(ArenaPayload::BigNum { value, .. }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("expected BigNum")),
            };
            push!(WideValue::Str(s));
        }
        ExtPureOp::BigNumIntValue => {
            let h = pop_ref_handle!("BigNum.intValue null");
            let v = match arena.get(h) {
                Some(ArenaPayload::BigNum { value, .. }) => {
                    value.parse::<i128>().map(|x| x as i32).unwrap_or_else(|_| value.parse::<f64>().unwrap_or(0.0) as i32)
                }
                _ => return Err(VmError::TypeMismatch("expected BigNum")),
            };
            push!(WideValue::Int(v));
        }
        ExtPureOp::BigNumLongValue => {
            let h = pop_ref_handle!("BigNum.longValue null");
            let v = match arena.get(h) {
                Some(ArenaPayload::BigNum { value, .. }) => {
                    value.parse::<i128>().map(|x| x as i64).unwrap_or_else(|_| value.parse::<f64>().unwrap_or(0.0) as i64)
                }
                _ => return Err(VmError::TypeMismatch("expected BigNum")),
            };
            push!(WideValue::Long(v));
        }
        ExtPureOp::BigNumDoubleValue => {
            let h = pop_ref_handle!("BigNum.doubleValue null");
            let v = match arena.get(h) {
                Some(ArenaPayload::BigNum { value, .. }) => value.parse::<f64>().unwrap_or(0.0),
                _ => return Err(VmError::TypeMismatch("expected BigNum")),
            };
            push!(WideValue::Double(v));
        }
        ExtPureOp::GameProfileGetId => {
            let h = pop_ref_handle!("GameProfile.getId null");
            let id = match arena.get(h) {
                Some(ArenaPayload::GameProfile { id, .. }) => *id,
                _ => return Err(VmError::TypeMismatch("expected GameProfile")),
            };
            if let Some((msb, lsb)) = id {
                let uh = arena.alloc_uuid(msb, lsb)?;
                push!(WideValue::Ref(uh));
            } else {
                push!(WideValue::Ref(0));
            }
        }
        ExtPureOp::GameProfileGetName => {
            let h = pop_ref_handle!("GameProfile.getName null");
            let name = match arena.get(h) {
                Some(ArenaPayload::GameProfile { name, .. }) => name.clone(),
                _ => return Err(VmError::TypeMismatch("expected GameProfile")),
            };
            push!(WideValue::Str(name));
        }
        ExtPureOp::GameProfileIsComplete => {
            let h = pop_ref_handle!("GameProfile.isComplete null");
            let yes = match arena.get(h) {
                Some(ArenaPayload::GameProfile { id, name }) => id.is_some() && !name.is_empty(),
                _ => return Err(VmError::TypeMismatch("expected GameProfile")),
            };
            push!(WideValue::Int(i32::from(yes)));
        }
    }
    let _ = host;
    Ok(())
}
