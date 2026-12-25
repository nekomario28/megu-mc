// SPDX-License-Identifier: LGPL-3.0-or-later
//! Bounded hook-local lambda invocation and the stream/comparator collectors it drains through,
//! under the arena call-depth cap.

use super::*;

/// Reusable bounded invocation of an `ArenaPayload::Lambda` (same-class method,
/// pure JDK method reference, host method reference, or constructor reference)
/// sharing caller `fuel`, `executed`, `arena`, and `depth + 1`.
#[allow(clippy::too_many_arguments)]
pub(super) fn invoke_arena_lambda(
    lambda_val: &WideValue,
    expected_sam: Option<(&str, &str)>,
    call_args: &[WideValue],
    caller: &VerifiedMethod,
    host: &mut dyn WideSubsetVmHost,
    fuel: u32,
    executed: &mut u32,
    arena: &mut HookArena,
    depth: usize,
) -> Result<Option<WideValue>, VmError> {
    if depth + 1 > MAX_LAMBDA_CALL_DEPTH {
        return Err(VmError::CallDepthExceeded {
            depth: depth + 1,
            max: MAX_LAMBDA_CALL_DEPTH,
        });
    }
    let WideValue::Ref(handle) = lambda_val else {
        return Err(VmError::TypeMismatch("lambda invocation on non-reference"));
    };
    let (lam_iface, lam_method, impl_owner, impl_name, impl_descriptor, impl_is_static, captures) =
        match arena.get(*handle) {
            Some(ArenaPayload::Lambda {
                sam_interface,
                sam_method,
                impl_owner,
                impl_name,
                impl_descriptor,
                impl_is_static,
                captures,
            }) => (
                sam_interface.clone(),
                sam_method.clone(),
                impl_owner.clone(),
                impl_name.clone(),
                impl_descriptor.clone(),
                *impl_is_static,
                captures.clone(),
            ),
            _ => {
                return Err(VmError::TypeMismatch(
                    "lambda invocation receiver is not an arena lambda",
                ))
            }
        };
    if let Some((want_iface, want_method)) = expected_sam {
        if lam_iface != want_iface || lam_method != want_method {
            return Err(VmError::ClassCastFailed {
                actual: lam_iface,
                expected: want_iface.to_string(),
            });
        }
    }
    // Built-in pure functional combinators (`Function.identity`, `Predicate.and/or/negate`,
    // `Function.andThen/compose`, `Consumer.andThen`, `Util.createIndexLookup`).
    if impl_owner == "$megu/builtin" {
        return match impl_name.as_str() {
            "identity" => Ok(call_args.first().cloned()),
            "pred_negate" => {
                let Some(pred) = captures.first() else {
                    return Err(VmError::TypeMismatch("pred_negate missing capture"));
                };
                let res = invoke_arena_lambda(
                    pred, None, call_args, caller, host, fuel, executed, arena, depth + 1,
                )?;
                let b = matches!(res, Some(WideValue::Int(i)) if i != 0);
                Ok(Some(WideValue::Int(i32::from(!b))))
            }
            "pred_and" => {
                let (Some(p1), Some(p2)) = (captures.first(), captures.get(1)) else {
                    return Err(VmError::TypeMismatch("pred_and missing captures"));
                };
                let r1 = invoke_arena_lambda(
                    p1, None, call_args, caller, host, fuel, executed, arena, depth + 1,
                )?;
                if !matches!(r1, Some(WideValue::Int(i)) if i != 0) {
                    return Ok(Some(WideValue::Int(0)));
                }
                let r2 = invoke_arena_lambda(
                    p2, None, call_args, caller, host, fuel, executed, arena, depth + 1,
                )?;
                Ok(Some(WideValue::Int(i32::from(matches!(
                    r2,
                    Some(WideValue::Int(i)) if i != 0
                )))))
            }
            "pred_or" => {
                let (Some(p1), Some(p2)) = (captures.first(), captures.get(1)) else {
                    return Err(VmError::TypeMismatch("pred_or missing captures"));
                };
                let r1 = invoke_arena_lambda(
                    p1, None, call_args, caller, host, fuel, executed, arena, depth + 1,
                )?;
                if matches!(r1, Some(WideValue::Int(i)) if i != 0) {
                    return Ok(Some(WideValue::Int(1)));
                }
                let r2 = invoke_arena_lambda(
                    p2, None, call_args, caller, host, fuel, executed, arena, depth + 1,
                )?;
                Ok(Some(WideValue::Int(i32::from(matches!(
                    r2,
                    Some(WideValue::Int(i)) if i != 0
                )))))
            }
            "fn_and_then" => {
                let (Some(f1), Some(f2)) = (captures.first(), captures.get(1)) else {
                    return Err(VmError::TypeMismatch("fn_and_then missing captures"));
                };
                let mid = invoke_arena_lambda(
                    f1, None, call_args, caller, host, fuel, executed, arena, depth + 1,
                )?
                .unwrap_or(WideValue::Ref(0));
                invoke_arena_lambda(
                    f2,
                    None,
                    std::slice::from_ref(&mid),
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth + 1,
                )
            }
            "fn_compose" => {
                let (Some(f1), Some(f2)) = (captures.first(), captures.get(1)) else {
                    return Err(VmError::TypeMismatch("fn_compose missing captures"));
                };
                let mid = invoke_arena_lambda(
                    f2, None, call_args, caller, host, fuel, executed, arena, depth + 1,
                )?
                .unwrap_or(WideValue::Ref(0));
                invoke_arena_lambda(
                    f1,
                    None,
                    std::slice::from_ref(&mid),
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth + 1,
                )
            }
            "consumer_and_then" => {
                let (Some(c1), Some(c2)) = (captures.first(), captures.get(1)) else {
                    return Err(VmError::TypeMismatch("consumer_and_then missing captures"));
                };
                let _ = invoke_arena_lambda(
                    c1, None, call_args, caller, host, fuel, executed, arena, depth + 1,
                )?;
                let _ = invoke_arena_lambda(
                    c2, None, call_args, caller, host, fuel, executed, arena, depth + 1,
                )?;
                Ok(None)
            }
            "index_lookup" => {
                let needle = call_args.first().cloned().unwrap_or(WideValue::Ref(0));
                let idx = captures
                    .iter()
                    .position(|x| wide_values_equal(x, &needle, arena))
                    .map_or(-1i32, |i| i as i32);
                Ok(Some(WideValue::Int(idx)))
            }
            "pred_all_of" => {
                for pred in &captures {
                    let res = invoke_arena_lambda(
                        pred, None, call_args, caller, host, fuel, executed, arena, depth + 1,
                    )?;
                    if !matches!(res, Some(WideValue::Int(i)) if i != 0) {
                        return Ok(Some(WideValue::Int(0)));
                    }
                }
                Ok(Some(WideValue::Int(1)))
            }
            "pred_any_of" => {
                for pred in &captures {
                    let res = invoke_arena_lambda(
                        pred, None, call_args, caller, host, fuel, executed, arena, depth + 1,
                    )?;
                    if matches!(res, Some(WideValue::Int(i)) if i != 0) {
                        return Ok(Some(WideValue::Int(1)));
                    }
                }
                Ok(Some(WideValue::Int(0)))
            }
            "pred_is_equal" => {
                let target = captures.first().cloned().unwrap_or(WideValue::Ref(0));
                let arg = call_args.first().cloned().unwrap_or(WideValue::Ref(0));
                Ok(Some(WideValue::Int(i32::from(wide_values_equal(
                    &target, &arg, arena,
                )))))
            }
            "entry_key" => {
                let arg = call_args.first().cloned().unwrap_or(WideValue::Ref(0));
                let k = match arg {
                    WideValue::Ref(h) if is_arena_handle(h) => match arena.get(h) {
                        Some(ArenaPayload::MapEntry { key, .. }) => key.clone(),
                        _ => WideValue::Ref(0),
                    },
                    _ => WideValue::Ref(0),
                };
                Ok(Some(k))
            }
            "list_add" => {
                let item = call_args.first().cloned().unwrap_or(WideValue::Ref(0));
                if let Some(WideValue::Ref(lh)) = captures.first() {
                    if let Some(ArenaPayload::List { items, .. }) = arena.get_mut(*lh) {
                        if items.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("Stream.mapMulti output cap"));
                        }
                        items.push(item);
                    }
                }
                Ok(None)
            }
            "entry_value" => {
                let arg = call_args.first().cloned().unwrap_or(WideValue::Ref(0));
                let v = match arg {
                    WideValue::Ref(h) if is_arena_handle(h) => match arena.get(h) {
                        Some(ArenaPayload::MapEntry { value, .. }) => value.clone(),
                        _ => WideValue::Ref(0),
                    },
                    _ => WideValue::Ref(0),
                };
                Ok(Some(v))
            }
            "entry_cmp_key" | "entry_cmp_val" => {
                let cmp = captures.first().cloned().unwrap_or(WideValue::Ref(0));
                let extract = |arg: &WideValue| -> WideValue {
                    match arg {
                        WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
                            Some(ArenaPayload::MapEntry { key, value }) => {
                                if impl_name == "entry_cmp_key" {
                                    key.clone()
                                } else {
                                    value.clone()
                                }
                            }
                            _ => WideValue::Ref(0),
                        },
                        _ => WideValue::Ref(0),
                    }
                };
                let a = extract(call_args.first().unwrap_or(&WideValue::Ref(0)));
                let b = extract(call_args.get(1).unwrap_or(&WideValue::Ref(0)));
                invoke_arena_lambda(
                    &cmp,
                    None,
                    &[a, b],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth + 1,
                )
            }
            "nano_time" => Ok(Some(WideValue::Long(0))),
            "memoize_1" | "memoize_2" => {
                let Some(inner) = captures.first() else {
                    return Err(VmError::TypeMismatch("memoize missing inner function"));
                };
                invoke_arena_lambda(
                    inner, None, call_args, caller, host, fuel, executed, arena, depth + 1,
                )
            }
            "prefix_consumer" => {
                let (Some(WideValue::Str(prefix)), Some(inner)) =
                    (captures.first(), captures.get(1))
                else {
                    return Err(VmError::TypeMismatch("prefix_consumer missing captures"));
                };
                let msg = match call_args.first() {
                    Some(WideValue::Str(s)) => format!("{prefix}{s}"),
                    Some(other) => format!("{prefix}{}", wide_value_to_string(other, arena)),
                    None => prefix.clone(),
                };
                invoke_arena_lambda(
                    inner,
                    None,
                    &[WideValue::Str(msg)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth + 1,
                )
            }
            _ => Err(VmError::TypeMismatch("unknown builtin lambda combinator")),
        };
    }
    let mut full_args = captures;
    full_args.extend_from_slice(call_args);
    if !impl_is_static && is_allowlisted_sam_method(&impl_owner, &impl_name, &impl_descriptor) {
        let Some(recv) = full_args.first() else {
            return Err(VmError::TypeMismatch("SAM method reference missing receiver"));
        };
        return invoke_arena_lambda(
            recv,
            Some((&impl_owner, &impl_name)),
            &full_args[1..],
            caller,
            host,
            fuel,
            executed,
            arena,
            depth + 1,
        );
    }
    if let Some(target_verified) = caller
        .lambda_targets
        .get(&(impl_name.clone(), impl_descriptor.clone()))
    {
        return execute_verified_wide_inner(
            target_verified,
            &full_args,
            host,
            fuel,
            executed,
            arena,
            depth + 1,
        );
    }
    if let Some(closure) = arena.active_closure.clone() {
        if let Some(pool_target) = closure.methods.get(&(
            impl_owner.clone(),
            impl_name.clone(),
            impl_descriptor.clone(),
        )) {
            if impl_name == "<init>" {
                let h = arena.alloc_pool_object(&impl_owner)?;
                let mut ctor_args = Vec::with_capacity(full_args.len() + 1);
                ctor_args.push(WideValue::Ref(h));
                ctor_args.extend(full_args);
                execute_verified_wide_inner(
                    pool_target,
                    &ctor_args,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth + 1,
                )?;
                return Ok(Some(WideValue::Ref(h)));
            }
            return execute_verified_wide_inner(
                pool_target,
                &full_args,
                host,
                fuel,
                executed,
                arena,
                depth + 1,
            );
        }
    }
    if impl_name == "<init>" && (arena_constructible(&impl_owner, Some(&impl_descriptor)) || impl_owner == caller.class_name) {
        let h = arena.alloc_object(&impl_owner)?;
        let init_payload = match impl_owner.as_str() {
            "java/util/ArrayList" => Some(ArenaPayload::List {
                class: "java/util/ArrayList",
                items: if impl_descriptor == "(Ljava/util/Collection;)V" {
                    extract_collection_items(&full_args[0], arena)?
                } else {
                    Vec::new()
                },
            }),
            "java/util/LinkedList" => Some(ArenaPayload::List {
                class: "java/util/LinkedList",
                items: if impl_descriptor == "(Ljava/util/Collection;)V" {
                    extract_collection_items(&full_args[0], arena)?
                } else {
                    Vec::new()
                },
            }),
            "java/util/HashMap" => Some(ArenaPayload::Map {
                class: "java/util/HashMap",
                entries: if impl_descriptor == "(Ljava/util/Map;)V" {
                    extract_map_entries(&full_args[0], arena)?
                } else {
                    Vec::new()
                },
            }),
            "java/util/LinkedHashMap" => Some(ArenaPayload::Map {
                class: "java/util/LinkedHashMap",
                entries: if impl_descriptor == "(Ljava/util/Map;)V" {
                    extract_map_entries(&full_args[0], arena)?
                } else {
                    Vec::new()
                },
            }),
            "java/util/HashSet" => Some(ArenaPayload::Set {
                class: "java/util/HashSet",
                items: Vec::new(),
            }),
            "java/util/LinkedHashSet" => Some(ArenaPayload::Set {
                class: "java/util/LinkedHashSet",
                items: Vec::new(),
            }),
            "java/lang/StringBuilder" | "java/lang/StringBuffer" => {
                Some(ArenaPayload::StringBuilder {
                    buf: if impl_descriptor == "(Ljava/lang/String;)V"
                        || impl_descriptor == "(Ljava/lang/CharSequence;)V"
                    {
                        extract_char_sequence(&full_args[0], arena)?
                    } else {
                        String::new()
                    },
                })
            }
            _ => None,
        };
        if let Some(slot) = arena.get_mut(h) {
            if let Some(payload) = init_payload {
                *slot = payload;
            } else if let ArenaPayload::Object {
                descriptor, args, ..
            } = slot
            {
                *descriptor = Some(impl_descriptor);
                *args = full_args;
            }
        }
        return Ok(Some(WideValue::Ref(h)));
    }
    let impl_opcode = if impl_is_static { 0xB8 } else { 0xB6 };
    if let Some(pure_op) =
        PureJdkOp::resolve(impl_opcode, &impl_owner, &impl_name, &impl_descriptor)
    {
        let mut mini_stack = full_args;
        let mut mini_slots: usize = mini_stack.iter().map(|v| v.ty().slot_width()).sum();
        let max_s = mini_slots.max(4) + 4;
        execute_pure_jdk_op(
            pure_op,
            &mut mini_stack,
            &mut mini_slots,
            max_s,
            caller,
            host,
            fuel,
            executed,
            arena,
            depth + 1,
        )?;
        return Ok(mini_stack.pop());
    }
    if let HostResolution::Kind(kind) =
        resolve_host_call(&impl_owner, &impl_name, &impl_descriptor)
    {
        let mut narrow_args = Vec::with_capacity(full_args.len());
        for v in &full_args {
            narrow_args.push(v.to_narrow()?);
        }
        reject_arena_escape(
            host.accepts_arena_handles(),
            &full_args,
            &format!("{kind:?}"),
        )?;
        return Ok(host.call(kind, &narrow_args)?.map(|v| v.to_wide()));
    }
    if let ModHostResolution::Kind(kind) =
        resolve_mod_host_call(&impl_owner, &impl_name, &impl_descriptor)
    {
        reject_arena_escape(
            host.accepts_arena_handles(),
            &full_args,
            &format!("{kind:?}"),
        )?;
        return host.call_wide(kind, &full_args);
    }
    Err(VmError::UnknownHostCall {
        offset: 0,
        class: impl_owner,
        method: impl_name,
        descriptor: impl_descriptor,
    })
}

pub(super) fn natural_compare_wide(a: &WideValue, b: &WideValue, arena: &HookArena) -> Result<std::cmp::Ordering, VmError> {
    match (a, b) {
        (WideValue::Str(x), WideValue::Str(y)) => Ok(x.cmp(y)),
        (WideValue::Int(x), WideValue::Int(y)) => Ok(x.cmp(y)),
        (WideValue::Long(x), WideValue::Long(y)) => Ok(x.cmp(y)),
        (WideValue::Float(x), WideValue::Float(y)) => Ok(x.total_cmp(y)),
        (WideValue::Double(x), WideValue::Double(y)) => Ok(x.total_cmp(y)),
        (WideValue::Ref(h1), WideValue::Ref(h2)) if is_arena_handle(*h1) && is_arena_handle(*h2) => {
            match (arena.get(*h1), arena.get(*h2)) {
                (
                    Some(ArenaPayload::Boxed { value: v1, .. }),
                    Some(ArenaPayload::Boxed { value: v2, .. }),
                ) => natural_compare_wide(v1, v2, arena),
                (
                    Some(ArenaPayload::EnumInstance { ordinal: o1, .. }),
                    Some(ArenaPayload::EnumInstance { ordinal: o2, .. }),
                ) => Ok(o1.cmp(o2)),
                _ => Err(VmError::TypeMismatch("values are not naturally comparable")),
            }
        }
        _ => Err(VmError::TypeMismatch("values are not naturally comparable")),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compare_wide_values(
    a: &WideValue,
    b: &WideValue,
    cmp: Option<&WideValue>,
    caller: &VerifiedMethod,
    host: &mut dyn WideSubsetVmHost,
    fuel: u32,
    executed: &mut u32,
    arena: &mut HookArena,
    depth: usize,
) -> Result<std::cmp::Ordering, VmError> {
    let Some(cmp_val) = cmp else {
        return natural_compare_wide(a, b, arena);
    };
    let WideValue::Ref(h) = cmp_val else {
        return Err(VmError::TypeMismatch("Comparator must be a reference"));
    };
    if let Some(ArenaPayload::Comparator { kind }) = arena.get(*h).cloned() {
        return match kind {
            ArenaComparatorKind::Natural => natural_compare_wide(a, b, arena),
            ArenaComparatorKind::Reverse => Ok(natural_compare_wide(a, b, arena)?.reverse()),
            ArenaComparatorKind::KeyExtractor { key_fn, reversed } => {
                let ka = invoke_arena_lambda(&key_fn, None, std::slice::from_ref(a), caller, host, fuel, executed, arena, depth)?
                    .ok_or(VmError::TypeMismatch("Comparator key extractor returned void"))?;
                let kb = invoke_arena_lambda(&key_fn, None, std::slice::from_ref(b), caller, host, fuel, executed, arena, depth)?
                    .ok_or(VmError::TypeMismatch("Comparator key extractor returned void"))?;
                let ord = natural_compare_wide(&ka, &kb, arena)?;
                Ok(if reversed { ord.reverse() } else { ord })
            }
            ArenaComparatorKind::IntKeyExtractor { key_fn, reversed } => {
                let ka = match invoke_arena_lambda(&key_fn, None, std::slice::from_ref(a), caller, host, fuel, executed, arena, depth)? {
                    Some(WideValue::Int(v)) => v,
                    _ => return Err(VmError::TypeMismatch("Comparator.comparingInt returned non-int")),
                };
                let kb = match invoke_arena_lambda(&key_fn, None, std::slice::from_ref(b), caller, host, fuel, executed, arena, depth)? {
                    Some(WideValue::Int(v)) => v,
                    _ => return Err(VmError::TypeMismatch("Comparator.comparingInt returned non-int")),
                };
                let ord = ka.cmp(&kb);
                Ok(if reversed { ord.reverse() } else { ord })
            }
        };
    }
    match invoke_arena_lambda(cmp_val, None, &[a.clone(), b.clone()], caller, host, fuel, executed, arena, depth)? {
        Some(WideValue::Int(c)) => Ok(c.cmp(&0)),
        _ => Err(VmError::TypeMismatch("Comparator.compare must return int")),
    }
}

pub(super) fn take_stream_items(handle: u32, arena: &mut HookArena) -> Result<Vec<WideValue>, VmError> {
    match arena.get_mut(handle) {
        Some(ArenaPayload::Stream { items, consumed }) => {
            if *consumed {
                return Err(VmError::TypeMismatch(
                    "Stream has already been operated upon or closed",
                ));
            }
            *consumed = true;
            Ok(std::mem::take(items))
        }
        _ => Err(VmError::TypeMismatch("expected hook-local Stream")),
    }
}

pub(super) fn take_int_stream_items(handle: u32, arena: &mut HookArena) -> Result<Vec<i32>, VmError> {
    match arena.get_mut(handle) {
        Some(ArenaPayload::IntStream { items, consumed }) => {
            if *consumed {
                return Err(VmError::TypeMismatch(
                    "IntStream has already been operated upon or closed",
                ));
            }
            *consumed = true;
            Ok(std::mem::take(items))
        }
        _ => Err(VmError::TypeMismatch("expected hook-local IntStream")),
    }
}

pub(super) fn extract_codec_desc(v: &WideValue, arena: &HookArena) -> Result<CodecDescriptor, VmError> {
    let WideValue::Ref(h) = v else {
        return Err(VmError::TypeMismatch("expected Codec reference"));
    };
    match arena.get(*h) {
        Some(ArenaPayload::Codec { desc, .. }) => Ok(desc.clone()),
        _ => Err(VmError::TypeMismatch("expected hook-local Codec descriptor")),
    }
}
