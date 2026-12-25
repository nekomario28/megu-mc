// SPDX-License-Identifier: LGPL-3.0-or-later
#![allow(unused_macros)]
//! Runtime-standard opcode execution, part 3: the Wave 3 tail, the Wave 4A path/System/package
//! intrinsics, and the Wave 4B Unicode and joptsimple families.

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_runtime_std_op_intrinsics(
    op: RuntimeStdOp,
    stack: &mut Vec<WideValue>,
    slots: &mut usize,
    max_stack: usize,
    caller: &VerifiedMethod,
    host: &mut dyn WideSubsetVmHost,
    fuel: u32,
    executed: &mut u32,
    arena: &mut HookArena,
    depth: usize,
) -> Result<(), VmError> {
    macro_rules! pop {
        () => {{
            let val = stack.pop().ok_or(VmError::StackUnderflow)?;
            *slots = slots.saturating_sub(val.ty().slot_width());
            val
        }};
    }
    macro_rules! pop_int {
        () => {
            match pop!() {
                WideValue::Int(i) => i,
                _ => return Err(VmError::TypeMismatch("expected int")),
            }
        };
    }
    macro_rules! pop_long {
        () => {
            match pop!() {
                WideValue::Long(l) => l,
                _ => return Err(VmError::TypeMismatch("expected long")),
            }
        };
    }
    macro_rules! pop_float {
        () => {
            match pop!() {
                WideValue::Float(f) => f,
                _ => return Err(VmError::TypeMismatch("expected float")),
            }
        };
    }
    macro_rules! pop_double {
        () => {
            match pop!() {
                WideValue::Double(d) => d,
                _ => return Err(VmError::TypeMismatch("expected double")),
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
            let next = *slots + v.ty().slot_width();
            if next > max_stack {
                return Err(VmError::VerifyStackOverflow { offset: 0 });
            }
            *slots = next;
            stack.push(v);
        }};
    }

    match op {
        // --- Wave 3 structural intrinsics ---
        RuntimeStdOp::ListReplaceAll => {
            let op_fn = pop!();
            let lh = pop_ref_handle!("List.replaceAll null");
            let current = match arena.get(lh) {
                Some(ArenaPayload::List { items, .. }) => items.clone(),
                _ => return Err(VmError::TypeMismatch("List.replaceAll expects List")),
            };
            let mut updated = Vec::with_capacity(current.len());
            for item in current {
                let mapped = invoke_arena_lambda(
                    &op_fn,
                    Some(("java/util/function/UnaryOperator", "apply")),
                    &[item],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?
                .unwrap_or(WideValue::Ref(0));
                updated.push(mapped);
            }
            if let Some(ArenaPayload::List { items, .. }) = arena.get_mut(lh) {
                *items = updated;
            }
        }
        RuntimeStdOp::CollectionSpliterator => {
            let src = pop!();
            let items = extract_collection_items(&src, arena)?;
            let sh = arena.alloc_stream(items)?;
            push!(WideValue::Ref(sh));
        }
        RuntimeStdOp::StreamSupportStream => {
            let _parallel = pop_int!();
            let sp = pop!();
            match sp {
                WideValue::Ref(h) if is_arena_handle(h) => match arena.get(h) {
                    Some(ArenaPayload::Stream { .. }) => push!(WideValue::Ref(h)),
                    _ => {
                        let items = extract_collection_items(&sp, arena).unwrap_or_default();
                        let sh = arena.alloc_stream(items)?;
                        push!(WideValue::Ref(sh));
                    }
                },
                _ => {
                    let sh = arena.alloc_stream(Vec::new())?;
                    push!(WideValue::Ref(sh));
                }
            }
        }
        RuntimeStdOp::SpliteratorsEmpty => {
            let sh = arena.alloc_stream(Vec::new())?;
            push!(WideValue::Ref(sh));
        }
        RuntimeStdOp::SpliteratorsFromIter => {
            let _characteristics = pop_int!();
            let iter = pop!();
            let items = match iter {
                WideValue::Ref(h) if is_arena_handle(h) => match arena.get_mut(h) {
                    Some(ArenaPayload::Iterator { items, index, .. }) => {
                        let rest = items[(*index).min(items.len())..].to_vec();
                        *index = items.len();
                        rest
                    }
                    _ => Vec::new(),
                },
                _ => Vec::new(),
            };
            let sh = arena.alloc_stream(items)?;
            push!(WideValue::Ref(sh));
        }
        RuntimeStdOp::UtilFetchChoiceType => {
            let _name = pop!();
            let _type_ref = pop!();
            // Vanilla dedicated server returns null whenever SharedConstants.CHECK_DATA_FIXER_SCHEMA == false.
            push!(WideValue::Ref(0));
        }
        RuntimeStdOp::MapCodecRecursive => {
            let _fn = pop!();
            let name = pop!();
            let h = arena.alloc(ArenaPayload::Object {
                class: "com/mojang/serialization/MapCodec".to_string(),
                descriptor: Some("(Ljava/lang/String;Ljava/util/function/Function;)V".to_string()),
                args: vec![name],
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::ArrayUtilsOp(which) => match which {
            0 | 1 => {
                // add(arr, val)
                let elem = pop!();
                let arr_v = pop!();
                let (kind, elem_cls, mut elems) = match arr_v {
                    WideValue::Ref(0) => {
                        let k = match &elem {
                            WideValue::Int(_) => ArrayKind::Int,
                            WideValue::Long(_) => ArrayKind::Long,
                            WideValue::Float(_) => ArrayKind::Float,
                            WideValue::Double(_) => ArrayKind::Double,
                            _ => ArrayKind::Ref,
                        };
                        let cls = if k == ArrayKind::Ref {
                            Some("java/lang/Object".to_string())
                        } else {
                            None
                        };
                        (k, cls, Vec::new())
                    }
                    WideValue::Ref(h) if is_arena_handle(h) => match arena.get(h) {
                        Some(ArenaPayload::Array {
                            kind,
                            element_class,
                            elements,
                        }) => (*kind, element_class.clone(), elements.clone()),
                        _ => return Err(VmError::TypeMismatch("ArrayUtils.add expects array")),
                    },
                    _ => return Err(VmError::TypeMismatch("ArrayUtils.add expects array")),
                };
                if elems.len() + 1 > MAX_ARENA_ARRAY_LEN {
                    return Err(VmError::ArenaExhausted("ArrayUtils.add cap"));
                }
                elems.push(elem);
                let out_h = arena.alloc(ArenaPayload::Array {
                    kind,
                    element_class: elem_cls,
                    elements: elems,
                })?;
                push!(WideValue::Ref(out_h));
            }
            2 => {
                // addAll(arr1, arr2)
                let arr2 = pop!();
                let arr1 = pop!();
                match (arr1, arr2) {
                    (WideValue::Ref(0), WideValue::Ref(0)) => push!(WideValue::Ref(0)),
                    (WideValue::Ref(0), WideValue::Ref(h2)) => {
                        let cloned = match arena.get(h2) {
                            Some(ArenaPayload::Array {
                                kind,
                                element_class,
                                elements,
                            }) => arena.alloc(ArenaPayload::Array {
                                kind: *kind,
                                element_class: element_class.clone(),
                                elements: elements.clone(),
                            })?,
                            _ => return Err(VmError::TypeMismatch("ArrayUtils.addAll expects array")),
                        };
                        push!(WideValue::Ref(cloned));
                    }
                    (WideValue::Ref(h1), WideValue::Ref(0)) => {
                        let cloned = match arena.get(h1) {
                            Some(ArenaPayload::Array {
                                kind,
                                element_class,
                                elements,
                            }) => arena.alloc(ArenaPayload::Array {
                                kind: *kind,
                                element_class: element_class.clone(),
                                elements: elements.clone(),
                            })?,
                            _ => return Err(VmError::TypeMismatch("ArrayUtils.addAll expects array")),
                        };
                        push!(WideValue::Ref(cloned));
                    }
                    (WideValue::Ref(h1), WideValue::Ref(h2)) => {
                        let (kind, elem_cls, mut elems) = match arena.get(h1) {
                            Some(ArenaPayload::Array {
                                kind,
                                element_class,
                                elements,
                            }) => (*kind, element_class.clone(), elements.clone()),
                            _ => return Err(VmError::TypeMismatch("ArrayUtils.addAll expects array")),
                        };
                        let extra = match arena.get(h2) {
                            Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                            _ => return Err(VmError::TypeMismatch("ArrayUtils.addAll expects array")),
                        };
                        if elems.len() + extra.len() > MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("ArrayUtils.addAll cap"));
                        }
                        elems.extend(extra);
                        let out_h = arena.alloc(ArenaPayload::Array {
                            kind,
                            element_class: elem_cls,
                            elements: elems,
                        })?;
                        push!(WideValue::Ref(out_h));
                    }
                    _ => return Err(VmError::TypeMismatch("ArrayUtils.addAll expects arrays")),
                }
            }
            3..=6 => {
                // indexOf / contains
                let needle = pop!();
                let arr_v = pop!();
                let is_contains = matches!(which, 5 | 6);
                let found_idx: i32 = match arr_v {
                    WideValue::Ref(0) => -1,
                    WideValue::Ref(h) if is_arena_handle(h) => match arena.get(h) {
                        Some(ArenaPayload::Array { elements, .. }) => elements
                            .iter()
                            .position(|e| wide_values_equal(e, &needle, arena))
                            .map_or(-1, |i| i as i32),
                        _ => -1,
                    },
                    _ => -1,
                };
                if is_contains {
                    push!(WideValue::Int(i32::from(found_idx >= 0)));
                } else {
                    push!(WideValue::Int(found_idx));
                }
            }
            7 => {
                // remove(arr, index)
                let idx = pop_int!();
                let arr_h = pop_ref_handle!("ArrayUtils.remove null");
                let (kind, elem_cls, mut elems) = match arena.get(arr_h) {
                    Some(ArenaPayload::Array {
                        kind,
                        element_class,
                        elements,
                    }) => (*kind, element_class.clone(), elements.clone()),
                    _ => return Err(VmError::TypeMismatch("ArrayUtils.remove expects array")),
                };
                if idx < 0 || (idx as usize) >= elems.len() {
                    return Err(VmError::UncaughtException {
                        class: "java/lang/IndexOutOfBoundsException".to_string(),
                        message: Some(format!("ArrayUtils.remove({idx})")),
                    });
                }
                elems.remove(idx as usize);
                let out_h = arena.alloc(ArenaPayload::Array {
                    kind,
                    element_class: elem_cls,
                    elements: elems,
                })?;
                push!(WideValue::Ref(out_h));
            }
            8 | 9 => {
                // removeElement(arr, val)
                let needle = pop!();
                let arr_v = pop!();
                match arr_v {
                    WideValue::Ref(0) => push!(WideValue::Ref(0)),
                    WideValue::Ref(h) if is_arena_handle(h) => {
                        let (kind, elem_cls, mut elems) = match arena.get(h) {
                            Some(ArenaPayload::Array {
                                kind,
                                element_class,
                                elements,
                            }) => (*kind, element_class.clone(), elements.clone()),
                            _ => {
                                return Err(VmError::TypeMismatch(
                                    "ArrayUtils.removeElement expects array",
                                ))
                            }
                        };
                        if let Some(pos) = elems
                            .iter()
                            .position(|e| wide_values_equal(e, &needle, arena))
                        {
                            elems.remove(pos);
                        }
                        let out_h = arena.alloc(ArenaPayload::Array {
                            kind,
                            element_class: elem_cls,
                            elements: elems,
                        })?;
                        push!(WideValue::Ref(out_h));
                    }
                    _ => return Err(VmError::TypeMismatch("ArrayUtils.removeElement expects array")),
                }
            }
            10 => {
                // subarray(arr, start, end)
                let end_raw = pop_int!();
                let start_raw = pop_int!();
                let arr_v = pop!();
                match arr_v {
                    WideValue::Ref(0) => push!(WideValue::Ref(0)),
                    WideValue::Ref(h) if is_arena_handle(h) => {
                        let (kind, elem_cls, elems) = match arena.get(h) {
                            Some(ArenaPayload::Array {
                                kind,
                                element_class,
                                elements,
                            }) => (*kind, element_class.clone(), elements.clone()),
                            _ => return Err(VmError::TypeMismatch("ArrayUtils.subarray expects array")),
                        };
                        let start = start_raw.max(0) as usize;
                        let end = (end_raw.max(0) as usize).min(elems.len());
                        let sliced = if start < end {
                            elems[start..end].to_vec()
                        } else {
                            Vec::new()
                        };
                        let out_h = arena.alloc(ArenaPayload::Array {
                            kind,
                            element_class: elem_cls,
                            elements: sliced,
                        })?;
                        push!(WideValue::Ref(out_h));
                    }
                    _ => return Err(VmError::TypeMismatch("ArrayUtils.subarray expects array")),
                }
            }
            11 => {
                // reverse(arr)V
                let arr_v = pop!();
                if let WideValue::Ref(h) = arr_v {
                    if is_arena_handle(h) {
                        if let Some(ArenaPayload::Array { elements, .. }) = arena.get_mut(h) {
                            elements.reverse();
                        }
                    }
                }
            }
            12 => {
                // toObject(primArr)
                let arr_v = pop!();
                match arr_v {
                    WideValue::Ref(0) => push!(WideValue::Ref(0)),
                    WideValue::Ref(h) if is_arena_handle(h) => {
                        let (kind, elems) = match arena.get(h) {
                            Some(ArenaPayload::Array { kind, elements, .. }) => {
                                (*kind, elements.clone())
                            }
                            _ => return Err(VmError::TypeMismatch("ArrayUtils.toObject expects array")),
                        };
                        let box_cls: &'static str = match kind {
                            ArrayKind::Boolean => "java/lang/Boolean",
                            ArrayKind::Byte => "java/lang/Byte",
                            ArrayKind::Short => "java/lang/Short",
                            ArrayKind::Char => "java/lang/Character",
                            ArrayKind::Int => "java/lang/Integer",
                            ArrayKind::Long => "java/lang/Long",
                            ArrayKind::Float => "java/lang/Float",
                            ArrayKind::Double => "java/lang/Double",
                            ArrayKind::Ref => "java/lang/Object",
                        };
                        let mut boxed = Vec::with_capacity(elems.len());
                        for e in elems {
                            let bh = arena.alloc_boxed(box_cls, e)?;
                            boxed.push(WideValue::Ref(bh));
                        }
                        let out_h = arena.alloc(ArenaPayload::Array {
                            kind: ArrayKind::Ref,
                            element_class: Some(box_cls.to_string()),
                            elements: boxed,
                        })?;
                        push!(WideValue::Ref(out_h));
                    }
                    _ => return Err(VmError::TypeMismatch("ArrayUtils.toObject expects array")),
                }
            }
            13 => {
                // toPrimitive(objArr)
                let arr_v = pop!();
                match arr_v {
                    WideValue::Ref(0) => push!(WideValue::Ref(0)),
                    WideValue::Ref(h) if is_arena_handle(h) => {
                        let (elem_cls, elems) = match arena.get(h) {
                            Some(ArenaPayload::Array {
                                element_class,
                                elements,
                                ..
                            }) => (element_class.clone(), elements.clone()),
                            _ => {
                                return Err(VmError::TypeMismatch(
                                    "ArrayUtils.toPrimitive expects array",
                                ))
                            }
                        };
                        let prim_kind = match elem_cls.as_deref() {
                            Some("java/lang/Boolean") => ArrayKind::Boolean,
                            Some("java/lang/Byte") => ArrayKind::Byte,
                            Some("java/lang/Short") => ArrayKind::Short,
                            Some("java/lang/Character") => ArrayKind::Char,
                            Some("java/lang/Long") => ArrayKind::Long,
                            Some("java/lang/Float") => ArrayKind::Float,
                            Some("java/lang/Double") => ArrayKind::Double,
                            _ => ArrayKind::Int,
                        };
                        let mut unboxed = Vec::with_capacity(elems.len());
                        for e in elems {
                            let val = match e {
                                WideValue::Ref(bh) if is_arena_handle(bh) => match arena.get(bh) {
                                    Some(ArenaPayload::Boxed { value, .. }) => value.clone(),
                                    _ => prim_kind.zero(),
                                },
                                _ => prim_kind.zero(),
                            };
                            unboxed.push(val);
                        }
                        let out_h = arena.alloc(ArenaPayload::Array {
                            kind: prim_kind,
                            element_class: None,
                            elements: unboxed,
                        })?;
                        push!(WideValue::Ref(out_h));
                    }
                    _ => return Err(VmError::TypeMismatch("ArrayUtils.toPrimitive expects array")),
                }
            }
            14 => {
                // clone(arr)
                let arr_v = pop!();
                match arr_v {
                    WideValue::Ref(0) => push!(WideValue::Ref(0)),
                    WideValue::Ref(h) if is_arena_handle(h) => {
                        let cloned = match arena.get(h) {
                            Some(ArenaPayload::Array {
                                kind,
                                element_class,
                                elements,
                            }) => arena.alloc(ArenaPayload::Array {
                                kind: *kind,
                                element_class: element_class.clone(),
                                elements: elements.clone(),
                            })?,
                            _ => return Err(VmError::TypeMismatch("ArrayUtils.clone expects array")),
                        };
                        push!(WideValue::Ref(cloned));
                    }
                    _ => return Err(VmError::TypeMismatch("ArrayUtils.clone expects array")),
                }
            }
            15 | 16 => {
                // isEmpty / isNotEmpty
                let arr_v = pop!();
                let empty = match arr_v {
                    WideValue::Ref(0) => true,
                    WideValue::Ref(h) if is_arena_handle(h) => match arena.get(h) {
                        Some(ArenaPayload::Array { elements, .. }) => elements.is_empty(),
                        _ => false,
                    },
                    _ => false,
                };
                push!(WideValue::Int(i32::from(if which == 15 { empty } else { !empty })));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        // --- Wave 4A: Pure normalized Path/Paths string algebra (zero host disk IO) ---
        RuntimeStdOp::PathOp(which) => match which {
            0 => {
                // Path.of(String, String[]) / Paths.get(String, String[])
                let more_v = pop!();
                let first = wide_value_to_string(&pop!(), arena);
                let mut combined = first.replace('\\', "/");
                if let WideValue::Ref(ah) = more_v {
                    if let Some(ArenaPayload::Array { elements, .. }) = arena.get(ah) {
                        for elem in elements {
                            let seg = wide_value_to_string(elem, arena).replace('\\', "/");
                            if seg.is_empty() {
                                continue;
                            }
                            if seg.starts_with('/') {
                                combined = seg;
                            } else if combined.is_empty() || combined.ends_with('/') {
                                combined.push_str(&seg);
                            } else {
                                combined.push('/');
                                combined.push_str(&seg);
                            }
                        }
                    }
                }
                let path = clean_posix_path(&combined);
                let h = arena.alloc(ArenaPayload::PathValue { path })?;
                push!(WideValue::Ref(h));
            }
            1 => {
                // Path.resolve(String|Path)
                let other_str = extract_path_string(&pop!(), arena);
                let base_str = extract_path_string(&pop!(), arena);
                let resolved = if other_str.is_empty() {
                    base_str
                } else if other_str.starts_with('/') {
                    clean_posix_path(&other_str)
                } else if base_str.is_empty() || base_str.ends_with('/') {
                    clean_posix_path(&format!("{base_str}{other_str}"))
                } else {
                    clean_posix_path(&format!("{base_str}/{other_str}"))
                };
                let h = arena.alloc(ArenaPayload::PathValue { path: resolved })?;
                push!(WideValue::Ref(h));
            }
            2 => {
                // Path.resolveSibling(String|Path)
                let other_str = extract_path_string(&pop!(), arena);
                let base_str = extract_path_string(&pop!(), arena);
                let parent = posix_parent(&base_str);
                let resolved = match parent {
                    None => clean_posix_path(&other_str),
                    Some(p) if other_str.is_empty() => p,
                    Some(_) if other_str.starts_with('/') => clean_posix_path(&other_str),
                    Some(p) if p.ends_with('/') => clean_posix_path(&format!("{p}{other_str}")),
                    Some(p) => clean_posix_path(&format!("{p}/{other_str}")),
                };
                let h = arena.alloc(ArenaPayload::PathValue { path: resolved })?;
                push!(WideValue::Ref(h));
            }
            3 => {
                // Path.getParent()
                let base_str = extract_path_string(&pop!(), arena);
                match posix_parent(&base_str) {
                    Some(p) => {
                        let h = arena.alloc(ArenaPayload::PathValue { path: p })?;
                        push!(WideValue::Ref(h));
                    }
                    None => push!(WideValue::Ref(0)),
                }
            }
            4 => {
                // Path.getFileName()
                let base_str = extract_path_string(&pop!(), arena);
                let parts = posix_name_components(&base_str);
                match parts.last() {
                    Some(last) => {
                        let h = arena.alloc(ArenaPayload::PathValue {
                            path: (*last).to_string(),
                        })?;
                        push!(WideValue::Ref(h));
                    }
                    None => push!(WideValue::Ref(0)),
                }
            }
            5 => {
                // Path.getRoot()
                let base_str = extract_path_string(&pop!(), arena);
                if base_str.starts_with('/') {
                    let h = arena.alloc(ArenaPayload::PathValue {
                        path: "/".to_string(),
                    })?;
                    push!(WideValue::Ref(h));
                } else {
                    push!(WideValue::Ref(0));
                }
            }
            6 => {
                // Path.normalize()
                let base_str = extract_path_string(&pop!(), arena);
                let norm = normalize_posix_path(&base_str);
                let h = arena.alloc(ArenaPayload::PathValue { path: norm })?;
                push!(WideValue::Ref(h));
            }
            7 => {
                // Path.toAbsolutePath() -> deterministic virtual sandbox root `/megu`
                let base_str = extract_path_string(&pop!(), arena);
                let abs = if base_str.starts_with('/') {
                    base_str
                } else if base_str.is_empty() {
                    "/megu".to_string()
                } else {
                    clean_posix_path(&format!("/megu/{base_str}"))
                };
                let h = arena.alloc(ArenaPayload::PathValue { path: abs })?;
                push!(WideValue::Ref(h));
            }
            8 => {
                // Path.relativize(Path)
                let other_str = extract_path_string(&pop!(), arena);
                let base_str = extract_path_string(&pop!(), arena);
                if base_str.starts_with('/') != other_str.starts_with('/') {
                    return Err(VmError::UncaughtException {
                        class: "java/lang/IllegalArgumentException".to_string(),
                        message: Some("Path.relativize requires matching root kind".to_string()),
                    });
                }
                let a = posix_name_components(&base_str);
                let b = posix_name_components(&other_str);
                let mut common = 0usize;
                while common < a.len() && common < b.len() && a[common] == b[common] {
                    common += 1;
                }
                let mut out: Vec<&str> = vec![".."; a.len() - common];
                out.extend_from_slice(&b[common..]);
                let rel = out.join("/");
                let h = arena.alloc(ArenaPayload::PathValue { path: rel })?;
                push!(WideValue::Ref(h));
            }
            9 => {
                // Path.startsWith(String|Path)
                let other_str = extract_path_string(&pop!(), arena);
                let base_str = extract_path_string(&pop!(), arena);
                let ok = base_str.starts_with('/') == other_str.starts_with('/')
                    && {
                        let a = posix_name_components(&base_str);
                        let b = posix_name_components(&other_str);
                        b.len() <= a.len() && a[..b.len()] == b[..]
                    };
                push!(WideValue::Int(i32::from(ok)));
            }
            10 => {
                // Path.endsWith(String|Path)
                let other_str = extract_path_string(&pop!(), arena);
                let base_str = extract_path_string(&pop!(), arena);
                let ok = if other_str.starts_with('/') {
                    base_str == other_str
                } else {
                    let a = posix_name_components(&base_str);
                    let b = posix_name_components(&other_str);
                    !b.is_empty() && b.len() <= a.len() && a[a.len() - b.len()..] == b[..]
                };
                push!(WideValue::Int(i32::from(ok)));
            }
            11 => {
                // Path.isAbsolute()
                let base_str = extract_path_string(&pop!(), arena);
                push!(WideValue::Int(i32::from(base_str.starts_with('/'))));
            }
            12 => {
                // Path.getNameCount()
                let base_str = extract_path_string(&pop!(), arena);
                let count = if base_str.is_empty() {
                    1
                } else {
                    posix_name_components(&base_str).len()
                };
                push!(WideValue::Int(count as i32));
            }
            13 => {
                // Path.getName(int)
                let idx = pop_int!();
                let base_str = extract_path_string(&pop!(), arena);
                let parts = posix_name_components(&base_str);
                let seg = if base_str.is_empty() && idx == 0 {
                    ""
                } else if idx >= 0 && (idx as usize) < parts.len() {
                    parts[idx as usize]
                } else {
                    return Err(VmError::UncaughtException {
                        class: "java/lang/IllegalArgumentException".to_string(),
                        message: Some(format!("Path.getName({idx}) out of bounds")),
                    });
                };
                let h = arena.alloc(ArenaPayload::PathValue {
                    path: seg.to_string(),
                })?;
                push!(WideValue::Ref(h));
            }
            14 => {
                // Path.subpath(int, int)
                let end = pop_int!();
                let begin = pop_int!();
                let base_str = extract_path_string(&pop!(), arena);
                let parts = posix_name_components(&base_str);
                if begin < 0 || end <= begin || (end as usize) > parts.len() {
                    return Err(VmError::UncaughtException {
                        class: "java/lang/IllegalArgumentException".to_string(),
                        message: Some(format!("Path.subpath({begin}, {end}) out of bounds")),
                    });
                }
                let sub = parts[begin as usize..end as usize].join("/");
                let h = arena.alloc(ArenaPayload::PathValue { path: sub })?;
                push!(WideValue::Ref(h));
            }
            15 => {
                // Path.compareTo(Path)
                let other_str = extract_path_string(&pop!(), arena);
                let base_str = extract_path_string(&pop!(), arena);
                let ord = match base_str.cmp(&other_str) {
                    std::cmp::Ordering::Less => -1,
                    std::cmp::Ordering::Equal => 0,
                    std::cmp::Ordering::Greater => 1,
                };
                push!(WideValue::Int(ord));
            }
            16 => {
                // Path.toString()
                let base_str = extract_path_string(&pop!(), arena);
                push!(WideValue::Str(base_str));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        // --- Wave 4A: Sandboxed deterministic System.getProperty / Runtime CPU+memory ---
        RuntimeStdOp::SystemGetProperty1 => {
            let key = wide_value_to_string(&pop!(), arena);
            match sandbox_system_property(&key) {
                Some(v) => push!(WideValue::Str(v.to_string())),
                None => push!(WideValue::Ref(0)),
            }
        }
        RuntimeStdOp::SystemGetProperty2 => {
            let default_v = pop!();
            let key = wide_value_to_string(&pop!(), arena);
            match sandbox_system_property(&key) {
                Some(v) => push!(WideValue::Str(v.to_string())),
                None => push!(default_v),
            }
        }
        RuntimeStdOp::RuntimeGetRuntime => {
            let h = arena.alloc(ArenaPayload::RuntimeToken)?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::RuntimeAvailableProcessors => {
            let _rt = pop_ref_handle!("Runtime.availableProcessors null");
            // Deterministic single-threaded hook sandbox reports 1 processor.
            push!(WideValue::Int(1));
        }
        RuntimeStdOp::RuntimeMemory(which) => {
            let _rt = pop_ref_handle!("Runtime memory query null");
            // Deterministic fixed sandbox memory figures (never leaks host RAM).
            let bytes: i64 = match which {
                0 => 256 * 1024 * 1024, // maxMemory
                1 => 64 * 1024 * 1024,  // totalMemory
                _ => 48 * 1024 * 1024,  // freeMemory
            };
            push!(WideValue::Long(bytes));
        }
        // --- Wave 4A: Package metadata & closed-JAR read-only resource streams ---
        RuntimeStdOp::ClassGetPackage => {
            let ch = pop_ref_handle!("Class.getPackage null");
            let pkg = match arena.get(ch) {
                Some(ArenaPayload::ClassToken { class }) => {
                    class.rfind('/').map(|idx| class[..idx].replace('/', "."))
                }
                _ => None,
            };
            match pkg {
                Some(name) => {
                    let ph = arena.alloc(ArenaPayload::PackageToken { name })?;
                    push!(WideValue::Ref(ph));
                }
                None => push!(WideValue::Ref(0)),
            }
        }
        RuntimeStdOp::PackageGetName => {
            let ph = pop_ref_handle!("Package.getName null");
            let name = match arena.get(ph) {
                Some(ArenaPayload::PackageToken { name }) => name.clone(),
                _ => String::new(),
            };
            push!(WideValue::Str(name));
        }
        RuntimeStdOp::ClassGetResourceAsStream | RuntimeStdOp::ClassLoaderGetResourceAsStream => {
            let raw_name = wide_value_to_string(&pop!(), arena);
            let recv_h = pop_ref_handle!("getResourceAsStream null");
            let resolved_path = if matches!(op, RuntimeStdOp::ClassGetResourceAsStream) {
                if let Some(stripped) = raw_name.strip_prefix('/') {
                    stripped.to_string()
                } else {
                    let pkg_prefix = match arena.get(recv_h) {
                        Some(ArenaPayload::ClassToken { class }) => class
                            .rfind('/')
                            .map(|idx| format!("{}/", &class[..idx]))
                            .unwrap_or_default(),
                        _ => String::new(),
                    };
                    format!("{pkg_prefix}{raw_name}")
                }
            } else {
                raw_name.trim_start_matches('/').to_string()
            };
            let lookup_key = normalize_posix_path(&resolved_path)
                .trim_start_matches('/')
                .to_string();
            let found_bytes = if lookup_key.contains('\0')
                || lookup_key.split('/').any(|s| s == "..")
            {
                None
            } else {
                arena
                    .active_closure
                    .as_ref()
                    .and_then(|c| c.resources.get(&lookup_key).cloned())
            };
            match found_bytes {
                Some(bytes) => {
                    let lim = bytes.len();
                    let sh = arena.alloc(ArenaPayload::ByteBuf {
                        class: "java/io/ByteArrayInputStream",
                        bytes,
                        reader_idx: 0,
                        writer_idx: lim,
                        big_endian: true,
                    })?;
                    push!(WideValue::Ref(sh));
                }
                None => push!(WideValue::Ref(0)),
            }
        }
        // --- Wave 4B: Pure Unicode java/text/BreakIterator ---
        RuntimeStdOp::BreakIteratorOp(which) => match which {
            0..=7 => {
                if which % 2 == 1 {
                    let _locale = pop!();
                }
                let mode = which / 2; // 0=line, 1=word, 2=char, 3=sentence
                let h = arena.alloc(ArenaPayload::BreakIterator {
                    mode,
                    text: String::new(),
                    boundaries: vec![0],
                    cursor: 0,
                })?;
                push!(WideValue::Ref(h));
            }
            8 => {
                // setText(String)
                let text = wide_value_to_string(&pop!(), arena);
                let bh = pop_ref_handle!("BreakIterator.setText null");
                if let Some(ArenaPayload::BreakIterator {
                    mode,
                    text: slot_text,
                    boundaries,
                    cursor,
                }) = arena.get_mut(bh)
                {
                    *boundaries = compute_break_boundaries(*mode, &text);
                    *slot_text = text;
                    *cursor = 0;
                }
            }
            9 => {
                // first()
                let bh = pop_ref_handle!("BreakIterator.first null");
                let pos = match arena.get_mut(bh) {
                    Some(ArenaPayload::BreakIterator {
                        boundaries, cursor, ..
                    }) => {
                        *cursor = 0;
                        *boundaries.first().unwrap_or(&0) as i32
                    }
                    _ => 0,
                };
                push!(WideValue::Int(pos));
            }
            10 => {
                // last()
                let bh = pop_ref_handle!("BreakIterator.last null");
                let pos = match arena.get_mut(bh) {
                    Some(ArenaPayload::BreakIterator {
                        boundaries, cursor, ..
                    }) => {
                        *cursor = boundaries.len().saturating_sub(1);
                        *boundaries.last().unwrap_or(&0) as i32
                    }
                    _ => 0,
                };
                push!(WideValue::Int(pos));
            }
            11 => {
                // next()
                let bh = pop_ref_handle!("BreakIterator.next null");
                let pos = match arena.get_mut(bh) {
                    Some(ArenaPayload::BreakIterator {
                        boundaries, cursor, ..
                    }) => {
                        if *cursor + 1 < boundaries.len() {
                            *cursor += 1;
                            boundaries[*cursor] as i32
                        } else {
                            *cursor = boundaries.len().saturating_sub(1);
                            -1 // BreakIterator.DONE
                        }
                    }
                    _ => -1,
                };
                push!(WideValue::Int(pos));
            }
            12 => {
                // next(int n)
                let n = pop_int!();
                let bh = pop_ref_handle!("BreakIterator.next(I) null");
                let pos = match arena.get_mut(bh) {
                    Some(ArenaPayload::BreakIterator {
                        boundaries, cursor, ..
                    }) => {
                        let target = (*cursor as i64) + i64::from(n);
                        if target < 0 {
                            *cursor = 0;
                            -1
                        } else if (target as usize) >= boundaries.len() {
                            *cursor = boundaries.len().saturating_sub(1);
                            -1
                        } else {
                            *cursor = target as usize;
                            boundaries[*cursor] as i32
                        }
                    }
                    _ => -1,
                };
                push!(WideValue::Int(pos));
            }
            13 => {
                // previous()
                let bh = pop_ref_handle!("BreakIterator.previous null");
                let pos = match arena.get_mut(bh) {
                    Some(ArenaPayload::BreakIterator {
                        boundaries, cursor, ..
                    }) if *cursor > 0 => {
                        *cursor -= 1;
                        boundaries[*cursor] as i32
                    }
                    _ => -1,
                };
                push!(WideValue::Int(pos));
            }
            14 => {
                // current()
                let bh = pop_ref_handle!("BreakIterator.current null");
                let pos = match arena.get(bh) {
                    Some(ArenaPayload::BreakIterator {
                        boundaries, cursor, ..
                    }) => *boundaries.get(*cursor).unwrap_or(&0) as i32,
                    _ => 0,
                };
                push!(WideValue::Int(pos));
            }
            15 => {
                // following(int offset)
                let off = pop_int!();
                let bh = pop_ref_handle!("BreakIterator.following null");
                let pos = match arena.get_mut(bh) {
                    Some(ArenaPayload::BreakIterator {
                        boundaries, cursor, ..
                    }) => {
                        if off < 0 {
                            return Err(VmError::UncaughtException {
                                class: "java/lang/IllegalArgumentException".to_string(),
                                message: Some("BreakIterator.following negative offset".to_string()),
                            });
                        }
                        let off_u = off as usize;
                        if let Some((idx, &b)) =
                            boundaries.iter().enumerate().find(|(_, &b)| b > off_u)
                        {
                            *cursor = idx;
                            b as i32
                        } else {
                            *cursor = boundaries.len().saturating_sub(1);
                            -1
                        }
                    }
                    _ => -1,
                };
                push!(WideValue::Int(pos));
            }
            16 => {
                // preceding(int offset)
                let off = pop_int!();
                let bh = pop_ref_handle!("BreakIterator.preceding null");
                let pos = match arena.get_mut(bh) {
                    Some(ArenaPayload::BreakIterator {
                        boundaries, cursor, ..
                    }) => {
                        if off < 0 {
                            return Err(VmError::UncaughtException {
                                class: "java/lang/IllegalArgumentException".to_string(),
                                message: Some("BreakIterator.preceding negative offset".to_string()),
                            });
                        }
                        let off_u = off as usize;
                        if let Some((idx, &b)) = boundaries
                            .iter()
                            .enumerate()
                            .rev()
                            .find(|(_, &b)| b < off_u)
                        {
                            *cursor = idx;
                            b as i32
                        } else {
                            *cursor = 0;
                            -1
                        }
                    }
                    _ => -1,
                };
                push!(WideValue::Int(pos));
            }
            17 => {
                // isBoundary(int offset)
                let off = pop_int!();
                let bh = pop_ref_handle!("BreakIterator.isBoundary null");
                let ok = match arena.get(bh) {
                    Some(ArenaPayload::BreakIterator { boundaries, .. }) if off >= 0 => {
                        boundaries.binary_search(&(off as usize)).is_ok()
                    }
                    _ => false,
                };
                push!(WideValue::Int(i32::from(ok)));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        // --- Wave 4B: joptsimple/internal/Strings ---
        RuntimeStdOp::JoptStringsOp(which) => match which {
            0 => {
                // repeat(char, int)
                let count = pop_int!().max(0) as usize;
                let ch = char::from_u32(pop_int!() as u32).unwrap_or('\0');
                if count.saturating_mul(ch.len_utf8()) > MAX_STRING_LEN {
                    return Err(VmError::StringTooLong {
                        len: count,
                        max: MAX_STRING_LEN,
                    });
                }
                let s: String = std::iter::repeat_n(ch, count).collect();
                push!(WideValue::Str(s));
            }
            1 => {
                // isNullOrEmpty(String)
                let v = pop!();
                let empty = match v {
                    WideValue::Ref(0) => true,
                    WideValue::Str(s) => s.is_empty(),
                    _ => false,
                };
                push!(WideValue::Int(i32::from(empty)));
            }
            2 => {
                // join(Iterable|[String, String)
                let sep = wide_value_to_string(&pop!(), arena);
                let src = pop!();
                let items = match &src {
                    WideValue::Ref(ah) if is_arena_handle(*ah) => match arena.get(*ah) {
                        Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                        _ => extract_collection_items(&src, arena)?,
                    },
                    _ => extract_collection_items(&src, arena)?,
                };
                let mut out = String::new();
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(&sep);
                    }
                    out.push_str(&wide_value_to_string(item, arena));
                    if out.len() > MAX_STRING_LEN {
                        return Err(VmError::StringTooLong {
                            len: out.len(),
                            max: MAX_STRING_LEN,
                        });
                    }
                }
                push!(WideValue::Str(out));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        // --- Wave 4B: net/minecraft/Util shuffle / random / iterable ---
        RuntimeStdOp::UtilWave4Op(which) => match which {
            0 => {
                // Util.shuffle(List, RandomSource)V — deterministic Fisher-Yates using host/arena RNG
                let rng_v = pop!();
                let list_h = pop_ref_handle!("Util.shuffle null list");
                let n = match arena.get(list_h) {
                    Some(ArenaPayload::List { items, .. }) => items.len(),
                    _ => return Err(VmError::TypeMismatch("Util.shuffle expects hook-local List")),
                };
                let mut seed: u64 = match rng_v {
                    WideValue::Ref(h) => u64::from(h).wrapping_mul(0x9E37_79B9_7F4A_7C15),
                    _ => 0x517C_C1B7_2722_0A95,
                };
                if let Some(ArenaPayload::List { items, .. }) = arena.get_mut(list_h) {
                    for i in (1..n).rev() {
                        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                        let j = ((seed >> 33) as usize) % (i + 1);
                        items.swap(i, j);
                    }
                }
            }
            1 => {
                // Util.shuffledCopy(Object[]|ObjectArrayList, RandomSource)List
                let rng_v = pop!();
                let src = pop!();
                let mut items = match &src {
                    WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
                        Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                        _ => extract_collection_items(&src, arena)?,
                    },
                    _ => extract_collection_items(&src, arena)?,
                };
                let mut seed: u64 = match rng_v {
                    WideValue::Ref(h) => u64::from(h).wrapping_mul(0x9E37_79B9_7F4A_7C15),
                    _ => 0x517C_C1B7_2722_0A95,
                };
                let n = items.len();
                for i in (1..n).rev() {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    let j = ((seed >> 33) as usize) % (i + 1);
                    items.swap(i, j);
                }
                let out_h = arena.alloc_list("java/util/ArrayList", items)?;
                push!(WideValue::Ref(out_h));
            }
            2 | 3 => {
                // Util.getRandom / Util.getRandomSafe
                let rng_v = pop!();
                let src = pop!();
                let items = match &src {
                    WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
                        Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                        _ => extract_collection_items(&src, arena)?,
                    },
                    _ => extract_collection_items(&src, arena)?,
                };
                let seed: u64 = match rng_v {
                    WideValue::Ref(h) => u64::from(h).wrapping_mul(0x9E37_79B9_7F4A_7C15),
                    _ => 0x517C_C1B7_2722_0A95,
                };
                if items.is_empty() {
                    if which == 3 {
                        let oh = arena.alloc_optional(None)?;
                        push!(WideValue::Ref(oh));
                    } else {
                        return Err(VmError::UncaughtException {
                            class: "java/lang/IllegalArgumentException".to_string(),
                            message: Some("Util.getRandom on empty collection".to_string()),
                        });
                    }
                } else {
                    let chosen = items[((seed >> 33) as usize) % items.len()].clone();
                    if which == 3 {
                        let oh = arena.alloc_optional(Some(chosen))?;
                        push!(WideValue::Ref(oh));
                    } else {
                        push!(chosen);
                    }
                }
            }
            4 | 5 => {
                // Util.findNextInIterable / findPreviousInIterable
                let target = pop!();
                let src = pop!();
                let items = extract_collection_items(&src, arena)?;
                if items.is_empty() {
                    push!(WideValue::Ref(0));
                } else if which == 4 {
                    let idx = items
                        .iter()
                        .position(|e| wide_values_equal(e, &target, arena))
                        .map(|i| (i + 1) % items.len())
                        .unwrap_or(0);
                    push!(items[idx].clone());
                } else {
                    let idx = items
                        .iter()
                        .position(|e| wide_values_equal(e, &target, arena))
                        .map(|i| if i == 0 { items.len() - 1 } else { i - 1 })
                        .unwrap_or(items.len() - 1);
                    push!(items[idx].clone());
                }
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        // --- Wave 4B: Deterministic single-thread hook-local java/lang/ThreadLocal ---
        RuntimeStdOp::ThreadLocalOp(which) => match which {
            0 => {
                // ThreadLocal.withInitial(Supplier)
                let supplier = pop!();
                let h = arena.alloc(ArenaPayload::ThreadLocalCell {
                    initial: Some(supplier),
                    value: None,
                })?;
                push!(WideValue::Ref(h));
            }
            1 => {
                // ThreadLocal.get()
                let th = pop_ref_handle!("ThreadLocal.get null");
                let existing = match arena.get(th) {
                    Some(ArenaPayload::ThreadLocalCell { value, initial }) => {
                        (value.clone(), initial.clone())
                    }
                    _ => return Err(VmError::TypeMismatch("expected ThreadLocal")),
                };
                match existing {
                    (Some(v), _) => push!(v),
                    (None, Some(sup)) => {
                        let computed = invoke_arena_lambda(
                            &sup,
                            None,
                            &[],
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth + 1,
                        )?
                        .unwrap_or(WideValue::Ref(0));
                        if let Some(ArenaPayload::ThreadLocalCell { value, .. }) = arena.get_mut(th)
                        {
                            *value = Some(computed.clone());
                        }
                        push!(computed);
                    }
                    (None, None) => push!(WideValue::Ref(0)),
                }
            }
            2 => {
                // ThreadLocal.set(Object)
                let val = pop!();
                let th = pop_ref_handle!("ThreadLocal.set null");
                if let Some(ArenaPayload::ThreadLocalCell { value, .. }) = arena.get_mut(th) {
                    *value = Some(val);
                }
            }
            3 => {
                // ThreadLocal.remove()
                let th = pop_ref_handle!("ThreadLocal.remove null");
                if let Some(ArenaPayload::ThreadLocalCell { value, .. }) = arena.get_mut(th) {
                    *value = None;
                }
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        // --- Wave 4B: Collection.removeAll/retainAll, ArrayList capacity, ListIterator ---
        RuntimeStdOp::CollectionExtraOp(which) => match which {
            0 | 1 => {
                // removeAll / retainAll
                let other_v = pop!();
                let coll_h = pop_ref_handle!("Collection.removeAll/retainAll null");
                let other_items = extract_collection_items(&other_v, arena)?;
                let is_retain = which == 1;
                let mut changed = false;
                let cur_items = extract_collection_items(&WideValue::Ref(coll_h), arena)?;
                let filtered: Vec<WideValue> = cur_items
                    .into_iter()
                    .filter(|item| {
                        let present = other_items
                            .iter()
                            .any(|o| wide_values_equal(item, o, arena));
                        let keep = if is_retain { present } else { !present };
                        if !keep {
                            changed = true;
                        }
                        keep
                    })
                    .collect();
                match arena.get_mut(coll_h) {
                    Some(ArenaPayload::List { items, .. })
                    | Some(ArenaPayload::Set { items, .. }) => {
                        *items = filtered;
                    }
                    _ => {
                        return Err(VmError::TypeMismatch(
                            "Collection.removeAll/retainAll expects hook-local Collection",
                        ))
                    }
                }
                push!(WideValue::Int(i32::from(changed)));
            }
            2 => {
                // ArrayList.trimToSize()V (no-op on bounded arena Vec)
                let _lh = pop_ref_handle!("ArrayList.trimToSize null");
            }
            3 => {
                // ArrayList.ensureCapacity(I)V (no-op on bounded arena Vec)
                let _cap = pop_int!();
                let _lh = pop_ref_handle!("ArrayList.ensureCapacity null");
            }
            4 => {
                // ListIterator.set(Object)V
                let val = pop!();
                let ih = pop_ref_handle!("ListIterator.set null");
                let info = match arena.get_mut(ih) {
                    Some(ArenaPayload::Iterator {
                        items,
                        index,
                        source,
                        last_removed,
                    }) => {
                        if *last_removed || *index == 0 || *index > items.len() {
                            return Err(VmError::UncaughtException {
                                class: "java/lang/IllegalStateException".to_string(),
                                message: Some("ListIterator.set illegal state".to_string()),
                            });
                        }
                        let pos = *index - 1;
                        items[pos] = val.clone();
                        (*source, pos)
                    }
                    _ => return Err(VmError::TypeMismatch("expected ListIterator")),
                };
                if let (Some(src_h), pos) = info {
                    if let Some(ArenaPayload::List { items, .. }) = arena.get_mut(src_h) {
                        if pos < items.len() {
                            items[pos] = val;
                        }
                    }
                }
            }
            5 => {
                // ListIterator.add(Object)V
                let val = pop!();
                let ih = pop_ref_handle!("ListIterator.add null");
                let info = match arena.get_mut(ih) {
                    Some(ArenaPayload::Iterator {
                        items,
                        index,
                        source,
                        last_removed,
                    }) => {
                        if items.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("ListIterator.add cap"));
                        }
                        let pos = (*index).min(items.len());
                        items.insert(pos, val.clone());
                        *index = pos + 1;
                        *last_removed = true;
                        (*source, pos)
                    }
                    _ => return Err(VmError::TypeMismatch("expected ListIterator")),
                };
                if let (Some(src_h), pos) = info {
                    if let Some(ArenaPayload::List { items, .. }) = arena.get_mut(src_h) {
                        if items.len() < MAX_ARENA_ARRAY_LEN {
                            let clamped = pos.min(items.len());
                            items.insert(clamped, val);
                        }
                    }
                }
            }
            6 => {
                // ListIterator.hasPrevious()Z
                let ih = pop_ref_handle!("ListIterator.hasPrevious null");
                let has_prev = match arena.get(ih) {
                    Some(ArenaPayload::Iterator { index, .. }) => *index > 0,
                    _ => false,
                };
                push!(WideValue::Int(i32::from(has_prev)));
            }
            7 => {
                // ListIterator.previous()Object
                let ih = pop_ref_handle!("ListIterator.previous null");
                let prev = match arena.get_mut(ih) {
                    Some(ArenaPayload::Iterator {
                        items,
                        index,
                        last_removed,
                        ..
                    }) => {
                        if *index == 0 || *index > items.len() {
                            return Err(VmError::UncaughtException {
                                class: "java/util/NoSuchElementException".to_string(),
                                message: Some("ListIterator.previous exhausted".to_string()),
                            });
                        }
                        *index -= 1;
                        *last_removed = false;
                        items[*index].clone()
                    }
                    _ => return Err(VmError::TypeMismatch("expected ListIterator")),
                };
                push!(prev);
            }
            8 => {
                // ListIterator.nextIndex()I
                let ih = pop_ref_handle!("ListIterator.nextIndex null");
                let idx = match arena.get(ih) {
                    Some(ArenaPayload::Iterator { index, .. }) => *index as i32,
                    _ => 0,
                };
                push!(WideValue::Int(idx));
            }
            9 => {
                // ListIterator.previousIndex()I
                let ih = pop_ref_handle!("ListIterator.previousIndex null");
                let idx = match arena.get(ih) {
                    Some(ArenaPayload::Iterator { index, .. }) => (*index as i32) - 1,
                    _ => -1,
                };
                push!(WideValue::Int(idx));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        _ => {
            return super::execute_runtime_std_op_wave4::execute_runtime_std_op_wave4(
                op, stack, slots, max_stack, caller, host, fuel, executed, arena, depth,
            );
        }
    }
    Ok(())
}
