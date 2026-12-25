// SPDX-License-Identifier: LGPL-3.0-or-later
#![allow(unused_macros)]
//! Runtime-standard opcode execution, part 1: the bounded Gson, CompletableFuture, stream,
//! Guava, Kotlin, and `net.minecraft.Util` intrinsic families.

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_runtime_std_op(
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
        // --- GsonBuilder / Gson ---
        RuntimeStdOp::GsonBuilderConfig0 => {
            let bh = pop_ref_handle!("GsonBuilder config on null");
            push!(WideValue::Ref(bh));
        }
        RuntimeStdOp::GsonBuilderConfig1 | RuntimeStdOp::GsonBuilderConfigDouble => {
            let _arg = pop!();
            let bh = pop_ref_handle!("GsonBuilder config on null");
            push!(WideValue::Ref(bh));
        }
        RuntimeStdOp::GsonBuilderConfigInt2 | RuntimeStdOp::GsonBuilderRegisterAdapter => {
            let _a2 = pop!();
            let _a1 = pop!();
            let bh = pop_ref_handle!("GsonBuilder config on null");
            push!(WideValue::Ref(bh));
        }
        RuntimeStdOp::GsonBuilderCreate => {
            let bh = pop_ref_handle!("GsonBuilder.create on null");
            let (pretty, no_html, nulls) = match arena.get(bh) {
                Some(ArenaPayload::Gson {
                    pretty_printing,
                    disable_html_escaping,
                    serialize_nulls,
                    ..
                }) => (*pretty_printing, *disable_html_escaping, *serialize_nulls),
                _ => (false, false, false),
            };
            let gh = arena.alloc(ArenaPayload::Gson {
                class: "com/google/gson/Gson",
                pretty_printing: pretty,
                disable_html_escaping: no_html,
                serialize_nulls: nulls,
            })?;
            push!(WideValue::Ref(gh));
        }
        RuntimeStdOp::GsonNewBuilder => {
            let _gh = pop_ref_handle!("Gson.newBuilder on null");
            let bh = arena.alloc(ArenaPayload::Gson {
                class: "com/google/gson/GsonBuilder",
                pretty_printing: false,
                disable_html_escaping: false,
                serialize_nulls: false,
            })?;
            push!(WideValue::Ref(bh));
        }
        RuntimeStdOp::GsonToJson => {
            let val = pop!();
            let _gh = pop_ref_handle!("Gson.toJson on null");
            let mut out = String::new();
            gson_serialize_value(&val, arena, &mut out, 0)?;
            push!(WideValue::Str(out));
        }
        RuntimeStdOp::GsonToJsonTree => {
            let val = pop!();
            let _gh = pop_ref_handle!("Gson.toJsonTree on null");
            let mut out = String::new();
            gson_serialize_value(&val, arena, &mut out, 0)?;
            let h = arena.alloc(ArenaPayload::Object {
                class: "com/google/gson/JsonElement".to_string(),
                descriptor: Some(out),
                args: Vec::new(),
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::GsonFromJson => {
            let target_cls = pop!();
            let src = pop!();
            let _gh = pop_ref_handle!("Gson.fromJson on null");
            let json_str = match &src {
                WideValue::Str(s) => s.clone(),
                WideValue::Ref(h) if *h != 0 => match arena.get(*h) {
                    Some(ArenaPayload::Object {
                        descriptor: Some(s),
                        ..
                    }) => s.clone(),
                    Some(ArenaPayload::TextStream { buf, cursor, .. }) => {
                        buf.get(*cursor..).unwrap_or("").to_string()
                    }
                    _ => wide_value_to_string(&src, arena),
                },
                _ => "null".to_string(),
            };
            let mut pos = 0;
            let parsed = gson_parse_value(json_str.as_bytes(), &mut pos, arena, 0)?;
            // If caller requested String.class explicitly, coerce to String.
            let target_name = match target_cls {
                WideValue::Ref(h) => match arena.get(h) {
                    Some(ArenaPayload::ClassToken { class }) => Some(class.as_str()),
                    _ => None,
                },
                _ => None,
            };
            let out_val = match target_name {
                Some("java/lang/String") => match parsed {
                    WideValue::Str(s) => WideValue::Str(s),
                    other => WideValue::Str(wide_value_to_string(&other, arena)),
                },
                _ => parsed,
            };
            push!(out_val);
        }
        // --- Bounded synchronous CompletableFuture ---
        RuntimeStdOp::CfCompletedFuture => {
            let val = pop!();
            let fh = arena.alloc(ArenaPayload::FutureVal {
                done: true,
                value: val,
                error: None,
                cancelled: false,
            })?;
            push!(WideValue::Ref(fh));
        }
        RuntimeStdOp::CfFailedFuture => {
            let err_h = match pop!() {
                WideValue::Ref(h) if h != 0 => h,
                _ => 0,
            };
            let fh = arena.alloc(ArenaPayload::FutureVal {
                done: true,
                value: WideValue::Ref(0),
                error: Some(err_h),
                cancelled: false,
            })?;
            push!(WideValue::Ref(fh));
        }
        RuntimeStdOp::CfComplete => {
            let val = pop!();
            let fh = pop_ref_handle!("CompletableFuture.complete on null");
            let changed = match arena.get_mut(fh) {
                Some(ArenaPayload::FutureVal {
                    done,
                    value,
                    error,
                    ..
                }) => {
                    if !*done {
                        *done = true;
                        *value = val;
                        *error = None;
                        1
                    } else {
                        0
                    }
                }
                _ => return Err(VmError::TypeMismatch("expected CompletableFuture")),
            };
            push!(WideValue::Int(changed));
        }
        RuntimeStdOp::CfCompleteExceptionally => {
            let err_h = match pop!() {
                WideValue::Ref(h) if h != 0 => h,
                _ => 0,
            };
            let fh = pop_ref_handle!("CompletableFuture.completeExceptionally on null");
            let changed = match arena.get_mut(fh) {
                Some(ArenaPayload::FutureVal { done, error, .. }) => {
                    if !*done {
                        *done = true;
                        *error = Some(err_h);
                        1
                    } else {
                        0
                    }
                }
                _ => return Err(VmError::TypeMismatch("expected CompletableFuture")),
            };
            push!(WideValue::Int(changed));
        }
        RuntimeStdOp::CfIsDone => {
            let fh = pop_ref_handle!("CompletableFuture.isDone on null");
            let done = matches!(
                arena.get(fh),
                Some(ArenaPayload::FutureVal { done: true, .. })
            );
            push!(WideValue::Int(i32::from(done)));
        }
        RuntimeStdOp::CfIsCompletedExceptionally => {
            let fh = pop_ref_handle!("CompletableFuture.isCompletedExceptionally on null");
            let bad = matches!(
                arena.get(fh),
                Some(ArenaPayload::FutureVal { error: Some(_), .. })
            );
            push!(WideValue::Int(i32::from(bad)));
        }
        RuntimeStdOp::CfIsCancelled => {
            let fh = pop_ref_handle!("CompletableFuture.isCancelled on null");
            let c = matches!(
                arena.get(fh),
                Some(ArenaPayload::FutureVal {
                    cancelled: true,
                    ..
                })
            );
            push!(WideValue::Int(i32::from(c)));
        }
        RuntimeStdOp::CfJoin => {
            let fh = pop_ref_handle!("CompletableFuture.join on null");
            match arena.get(fh).cloned() {
                Some(ArenaPayload::FutureVal {
                    done: true,
                    value,
                    error: None,
                    ..
                }) => push!(value),
                Some(ArenaPayload::FutureVal {
                    error: Some(eh), ..
                }) => {
                    let cls = resolve_runtime_class(&WideValue::Ref(eh), arena, host)
                        .map(Cow::into_owned)
                        .unwrap_or_else(|| "java/util/concurrent/CompletionException".to_string());
                    return Err(VmError::UncaughtException {
                        class: cls,
                        message: extract_throwable_message(&WideValue::Ref(eh), arena),
                    });
                }
                Some(ArenaPayload::FutureVal { done: false, .. }) => {
                    return Err(VmError::TypeMismatch(
                        "synchronous CompletableFuture.join on incomplete future",
                    ));
                }
                _ => return Err(VmError::TypeMismatch("expected CompletableFuture")),
            }
        }
        RuntimeStdOp::CfGetNow => {
            let fallback = pop!();
            let fh = pop_ref_handle!("CompletableFuture.getNow on null");
            match arena.get(fh).cloned() {
                Some(ArenaPayload::FutureVal {
                    done: true,
                    value,
                    error: None,
                    ..
                }) => push!(value),
                Some(ArenaPayload::FutureVal { done: false, .. }) => push!(fallback),
                Some(ArenaPayload::FutureVal {
                    error: Some(eh), ..
                }) => {
                    return Err(VmError::UncaughtException {
                        class: "java/util/concurrent/CompletionException".to_string(),
                        message: extract_throwable_message(&WideValue::Ref(eh), arena),
                    });
                }
                _ => return Err(VmError::TypeMismatch("expected CompletableFuture")),
            }
        }
        RuntimeStdOp::CfThenApply => {
            let func = pop!();
            let fh = pop_ref_handle!("CompletableFuture.thenApply on null");
            match arena.get(fh).cloned() {
                Some(ArenaPayload::FutureVal {
                    done: true,
                    value,
                    error: None,
                    ..
                }) => {
                    let mapped = invoke_arena_lambda(
                        &func,
                        None,
                        &[value],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?
                    .unwrap_or(WideValue::Ref(0));
                    let nh = arena.alloc(ArenaPayload::FutureVal {
                        done: true,
                        value: mapped,
                        error: None,
                        cancelled: false,
                    })?;
                    push!(WideValue::Ref(nh));
                }
                Some(ArenaPayload::FutureVal { error, .. }) => {
                    let nh = arena.alloc(ArenaPayload::FutureVal {
                        done: error.is_some(),
                        value: WideValue::Ref(0),
                        error,
                        cancelled: false,
                    })?;
                    push!(WideValue::Ref(nh));
                }
                _ => return Err(VmError::TypeMismatch("expected CompletableFuture")),
            }
        }
        RuntimeStdOp::CfThenCompose => {
            let func = pop!();
            let fh = pop_ref_handle!("CompletableFuture.thenCompose on null");
            match arena.get(fh).cloned() {
                Some(ArenaPayload::FutureVal {
                    done: true,
                    value,
                    error: None,
                    ..
                }) => {
                    let res = invoke_arena_lambda(
                        &func,
                        None,
                        &[value],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?
                    .unwrap_or(WideValue::Ref(0));
                    push!(res);
                }
                Some(ArenaPayload::FutureVal { error, .. }) => {
                    let nh = arena.alloc(ArenaPayload::FutureVal {
                        done: error.is_some(),
                        value: WideValue::Ref(0),
                        error,
                        cancelled: false,
                    })?;
                    push!(WideValue::Ref(nh));
                }
                _ => return Err(VmError::TypeMismatch("expected CompletableFuture")),
            }
        }
        RuntimeStdOp::CfThenAccept => {
            let consumer = pop!();
            let fh = pop_ref_handle!("CompletableFuture.thenAccept on null");
            match arena.get(fh).cloned() {
                Some(ArenaPayload::FutureVal {
                    done: true,
                    value,
                    error: None,
                    ..
                }) => {
                    invoke_arena_lambda(
                        &consumer,
                        None,
                        &[value],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?;
                    let nh = arena.alloc(ArenaPayload::FutureVal {
                        done: true,
                        value: WideValue::Ref(0),
                        error: None,
                        cancelled: false,
                    })?;
                    push!(WideValue::Ref(nh));
                }
                Some(ArenaPayload::FutureVal { error, .. }) => {
                    let nh = arena.alloc(ArenaPayload::FutureVal {
                        done: error.is_some(),
                        value: WideValue::Ref(0),
                        error,
                        cancelled: false,
                    })?;
                    push!(WideValue::Ref(nh));
                }
                _ => return Err(VmError::TypeMismatch("expected CompletableFuture")),
            }
        }
        RuntimeStdOp::CfThenRun => {
            let runnable = pop!();
            let fh = pop_ref_handle!("CompletableFuture.thenRun on null");
            match arena.get(fh).cloned() {
                Some(ArenaPayload::FutureVal {
                    done: true,
                    error: None,
                    ..
                }) => {
                    invoke_arena_lambda(
                        &runnable,
                        None,
                        &[],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?;
                    let nh = arena.alloc(ArenaPayload::FutureVal {
                        done: true,
                        value: WideValue::Ref(0),
                        error: None,
                        cancelled: false,
                    })?;
                    push!(WideValue::Ref(nh));
                }
                Some(ArenaPayload::FutureVal { error, .. }) => {
                    let nh = arena.alloc(ArenaPayload::FutureVal {
                        done: error.is_some(),
                        value: WideValue::Ref(0),
                        error,
                        cancelled: false,
                    })?;
                    push!(WideValue::Ref(nh));
                }
                _ => return Err(VmError::TypeMismatch("expected CompletableFuture")),
            }
        }
        RuntimeStdOp::CfThenCombine => {
            let bifn = pop!();
            let other_h = pop_ref_handle!("CompletableFuture.thenCombine other null");
            let fh = pop_ref_handle!("CompletableFuture.thenCombine on null");
            match (arena.get(fh).cloned(), arena.get(other_h).cloned()) {
                (
                    Some(ArenaPayload::FutureVal {
                        done: true,
                        value: v1,
                        error: None,
                        ..
                    }),
                    Some(ArenaPayload::FutureVal {
                        done: true,
                        value: v2,
                        error: None,
                        ..
                    }),
                ) => {
                    let combined = invoke_arena_lambda(
                        &bifn,
                        None,
                        &[v1, v2],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?
                    .unwrap_or(WideValue::Ref(0));
                    let nh = arena.alloc(ArenaPayload::FutureVal {
                        done: true,
                        value: combined,
                        error: None,
                        cancelled: false,
                    })?;
                    push!(WideValue::Ref(nh));
                }
                _ => {
                    let nh = arena.alloc(ArenaPayload::FutureVal {
                        done: false,
                        value: WideValue::Ref(0),
                        error: None,
                        cancelled: false,
                    })?;
                    push!(WideValue::Ref(nh));
                }
            }
        }
        RuntimeStdOp::CfExceptionally => {
            let func = pop!();
            let fh = pop_ref_handle!("CompletableFuture.exceptionally on null");
            match arena.get(fh).cloned() {
                Some(ArenaPayload::FutureVal {
                    error: Some(eh), ..
                }) => {
                    let recovered = invoke_arena_lambda(
                        &func,
                        None,
                        &[WideValue::Ref(eh)],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?
                    .unwrap_or(WideValue::Ref(0));
                    let nh = arena.alloc(ArenaPayload::FutureVal {
                        done: true,
                        value: recovered,
                        error: None,
                        cancelled: false,
                    })?;
                    push!(WideValue::Ref(nh));
                }
                Some(other) => {
                    let nh = arena.alloc(other)?;
                    push!(WideValue::Ref(nh));
                }
                _ => return Err(VmError::TypeMismatch("expected CompletableFuture")),
            }
        }
        RuntimeStdOp::CfHandle => {
            let bifn = pop!();
            let fh = pop_ref_handle!("CompletableFuture.handle on null");
            match arena.get(fh).cloned() {
                Some(ArenaPayload::FutureVal {
                    done: true,
                    value,
                    error,
                    ..
                }) => {
                    let err_val = WideValue::Ref(error.unwrap_or(0));
                    let out = invoke_arena_lambda(
                        &bifn,
                        None,
                        &[value, err_val],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?
                    .unwrap_or(WideValue::Ref(0));
                    let nh = arena.alloc(ArenaPayload::FutureVal {
                        done: true,
                        value: out,
                        error: None,
                        cancelled: false,
                    })?;
                    push!(WideValue::Ref(nh));
                }
                _ => return Err(VmError::TypeMismatch("expected completed CompletableFuture")),
            }
        }
        RuntimeStdOp::CfWhenComplete => {
            let bicons = pop!();
            let fh = pop_ref_handle!("CompletableFuture.whenComplete on null");
            match arena.get(fh).cloned() {
                Some(ArenaPayload::FutureVal {
                    done: true,
                    value,
                    error,
                    ..
                }) => {
                    let err_val = WideValue::Ref(error.unwrap_or(0));
                    invoke_arena_lambda(
                        &bicons,
                        None,
                        &[value, err_val],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?;
                    push!(WideValue::Ref(fh));
                }
                _ => push!(WideValue::Ref(fh)),
            }
        }
        RuntimeStdOp::CfAllOf => {
            let arr_h = pop_ref_handle!("CompletableFuture.allOf on null");
            let mut first_err: Option<u32> = None;
            let mut all_done = true;
            if let Some(ArenaPayload::Array { elements, .. }) = arena.get(arr_h) {
                for el in elements {
                    if let WideValue::Ref(fh) = el {
                        if let Some(ArenaPayload::FutureVal { done, error, .. }) = arena.get(*fh) {
                            if !*done {
                                all_done = false;
                            }
                            if first_err.is_none() && error.is_some() {
                                first_err = *error;
                            }
                        }
                    }
                }
            }
            let nh = arena.alloc(ArenaPayload::FutureVal {
                done: all_done,
                value: WideValue::Ref(0),
                error: first_err,
                cancelled: false,
            })?;
            push!(WideValue::Ref(nh));
        }
        RuntimeStdOp::CfAnyOf => {
            let arr_h = pop_ref_handle!("CompletableFuture.anyOf on null");
            let mut winner: Option<ArenaPayload> = None;
            if let Some(ArenaPayload::Array { elements, .. }) = arena.get(arr_h) {
                for el in elements {
                    if let WideValue::Ref(fh) = el {
                        if let Some(p @ ArenaPayload::FutureVal { done: true, .. }) = arena.get(*fh)
                        {
                            winner = Some(p.clone());
                            break;
                        }
                    }
                }
            }
            let nh = arena.alloc(winner.unwrap_or(ArenaPayload::FutureVal {
                done: false,
                value: WideValue::Ref(0),
                error: None,
                cancelled: false,
            }))?;
            push!(WideValue::Ref(nh));
        }
        // --- Extended Collectors ---
        RuntimeStdOp::CollectorsToMap4 => {
            let _map_factory = pop!();
            let merge_fn = pop!();
            let val_fn = pop!();
            let key_fn = pop!();
            let h = arena.alloc_collector(StreamCollectorKind::ToMap {
                key_fn,
                val_fn,
                merge_fn: Some(merge_fn),
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::CollectorsGroupingBy1 => {
            let classifier = pop!();
            let h = arena.alloc_collector(StreamCollectorKind::GroupingBy {
                classifier,
                downstream: None,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::CollectorsGroupingBy2 => {
            let dh = pop_ref_handle!("Collectors.groupingBy downstream null");
            let classifier = pop!();
            let ds = match arena.get(dh) {
                Some(ArenaPayload::Collector { kind }) => kind.clone(),
                _ => return Err(VmError::TypeMismatch("expected Collector")),
            };
            let h = arena.alloc_collector(StreamCollectorKind::GroupingBy {
                classifier,
                downstream: Some(Box::new(ds)),
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::CollectorsMapping => {
            let dh = pop_ref_handle!("Collectors.mapping downstream null");
            let mapper = pop!();
            let ds = match arena.get(dh) {
                Some(ArenaPayload::Collector { kind }) => kind.clone(),
                _ => return Err(VmError::TypeMismatch("expected Collector")),
            };
            let h = arena.alloc_collector(StreamCollectorKind::Mapping {
                mapper,
                downstream: Box::new(ds),
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::CollectorsPartitioningBy1 => {
            let predicate = pop!();
            let h = arena.alloc_collector(StreamCollectorKind::PartitioningBy { predicate })?;
            push!(WideValue::Ref(h));
        }
        // --- LongStream ---
        RuntimeStdOp::LongStreamEmpty => {
            let h = arena.alloc(ArenaPayload::LongStream {
                items: Vec::new(),
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::LongStreamOf1 => {
            let v = pop_long!();
            let h = arena.alloc(ArenaPayload::LongStream {
                items: vec![v],
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::LongStreamOfArray => {
            let ah = pop_ref_handle!("LongStream.of(long[]) null");
            let items: Vec<i64> = match arena.get(ah) {
                Some(ArenaPayload::Array { elements, .. }) => elements
                    .iter()
                    .map(|e| match e {
                        WideValue::Long(l) => *l,
                        _ => 0,
                    })
                    .collect(),
                _ => return Err(VmError::TypeMismatch("expected long[]")),
            };
            let h = arena.alloc(ArenaPayload::LongStream {
                items,
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::LongStreamRange(closed) => {
            let end = pop_long!();
            let start = pop_long!();
            let count = if closed {
                if end >= start {
                    (end as i128 - start as i128 + 1) as usize
                } else {
                    0
                }
            } else if end > start {
                (end as i128 - start as i128) as usize
            } else {
                0
            };
            if count > MAX_ARENA_ARRAY_LEN {
                return Err(VmError::ArenaExhausted("LongStream.range exceeds cap"));
            }
            let items: Vec<i64> = (0..count).map(|i| start.wrapping_add(i as i64)).collect();
            let h = arena.alloc(ArenaPayload::LongStream {
                items,
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::LongStreamMap => {
            let f = pop!();
            let sh = pop_ref_handle!("LongStream.map null");
            let items = match arena.get_mut(sh) {
                Some(ArenaPayload::LongStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("LongStream consumed or invalid")),
            };
            let mut out = Vec::with_capacity(items.len());
            for v in items {
                match invoke_arena_lambda(
                    &f,
                    None,
                    &[WideValue::Long(v)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )? {
                    Some(WideValue::Long(r)) => out.push(r),
                    _ => return Err(VmError::TypeMismatch("LongUnaryOperator expected long")),
                }
            }
            let h = arena.alloc(ArenaPayload::LongStream {
                items: out,
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::LongStreamFilter => {
            let pred = pop!();
            let sh = pop_ref_handle!("LongStream.filter null");
            let items = match arena.get_mut(sh) {
                Some(ArenaPayload::LongStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("LongStream consumed or invalid")),
            };
            let mut out = Vec::new();
            for v in items {
                if matches!(
                    invoke_arena_lambda(
                        &pred,
                        None,
                        &[WideValue::Long(v)],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?,
                    Some(WideValue::Int(i)) if i != 0
                ) {
                    out.push(v);
                }
            }
            let h = arena.alloc(ArenaPayload::LongStream {
                items: out,
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::LongStreamBoxed => {
            let sh = pop_ref_handle!("LongStream.boxed null");
            let items = match arena.get_mut(sh) {
                Some(ArenaPayload::LongStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("LongStream consumed or invalid")),
            };
            let mut boxed = Vec::with_capacity(items.len());
            for v in items {
                boxed.push(WideValue::Ref(
                    arena.alloc_boxed("java/lang/Long", WideValue::Long(v))?,
                ));
            }
            let h = arena.alloc_stream(boxed)?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::LongStreamMapToObj => {
            let f = pop!();
            let sh = pop_ref_handle!("LongStream.mapToObj null");
            let items = match arena.get_mut(sh) {
                Some(ArenaPayload::LongStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("LongStream consumed or invalid")),
            };
            let mut out = Vec::with_capacity(items.len());
            for v in items {
                let r = invoke_arena_lambda(
                    &f,
                    None,
                    &[WideValue::Long(v)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?
                .unwrap_or(WideValue::Ref(0));
                out.push(r);
            }
            let h = arena.alloc_stream(out)?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::LongStreamSum => {
            let sh = pop_ref_handle!("LongStream.sum null");
            let sum: i64 = match arena.get_mut(sh) {
                Some(ArenaPayload::LongStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    items.iter().copied().fold(0i64, i64::wrapping_add)
                }
                _ => return Err(VmError::TypeMismatch("LongStream consumed or invalid")),
            };
            push!(WideValue::Long(sum));
        }
        RuntimeStdOp::LongStreamCount => {
            let sh = pop_ref_handle!("LongStream.count null");
            let len: i64 = match arena.get_mut(sh) {
                Some(ArenaPayload::LongStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    items.len() as i64
                }
                _ => return Err(VmError::TypeMismatch("LongStream consumed or invalid")),
            };
            push!(WideValue::Long(len));
        }
        RuntimeStdOp::LongStreamToArray => {
            let sh = pop_ref_handle!("LongStream.toArray null");
            let items = match arena.get_mut(sh) {
                Some(ArenaPayload::LongStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("LongStream consumed or invalid")),
            };
            let ah = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Long,
                element_class: None,
                elements: items.into_iter().map(WideValue::Long).collect(),
            })?;
            push!(WideValue::Ref(ah));
        }
        RuntimeStdOp::LongStreamMatch(mode) => {
            let pred = pop!();
            let sh = pop_ref_handle!("LongStream.*Match null");
            let items = match arena.get_mut(sh) {
                Some(ArenaPayload::LongStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("LongStream consumed or invalid")),
            };
            let mut ans = mode != 0;
            for v in items {
                let ok = matches!(
                    invoke_arena_lambda(
                        &pred,
                        None,
                        &[WideValue::Long(v)],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?,
                    Some(WideValue::Int(i)) if i != 0
                );
                if mode == 0 && ok {
                    ans = true;
                    break;
                } else if (mode == 1 && !ok) || (mode == 2 && ok) {
                    ans = false;
                    break;
                }
            }
            push!(WideValue::Int(i32::from(ans)));
        }
        RuntimeStdOp::LongStreamForEach => {
            let cons = pop!();
            let sh = pop_ref_handle!("LongStream.forEach null");
            let items = match arena.get_mut(sh) {
                Some(ArenaPayload::LongStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("LongStream consumed or invalid")),
            };
            for v in items {
                invoke_arena_lambda(
                    &cons,
                    None,
                    &[WideValue::Long(v)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?;
            }
        }
        RuntimeStdOp::LongStreamDistinct => {
            let sh = pop_ref_handle!("LongStream.distinct null");
            let items = match arena.get_mut(sh) {
                Some(ArenaPayload::LongStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("LongStream consumed or invalid")),
            };
            let mut uniq = Vec::new();
            for v in items {
                if !uniq.contains(&v) {
                    uniq.push(v);
                }
            }
            let h = arena.alloc(ArenaPayload::LongStream {
                items: uniq,
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::LongStreamSorted => {
            let sh = pop_ref_handle!("LongStream.sorted null");
            let mut items = match arena.get_mut(sh) {
                Some(ArenaPayload::LongStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("LongStream consumed or invalid")),
            };
            items.sort_unstable();
            let h = arena.alloc(ArenaPayload::LongStream {
                items,
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::LongStreamLimit => {
            let n = pop_long!().max(0) as usize;
            let sh = pop_ref_handle!("LongStream.limit null");
            let mut items = match arena.get_mut(sh) {
                Some(ArenaPayload::LongStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("LongStream consumed or invalid")),
            };
            items.truncate(n);
            let h = arena.alloc(ArenaPayload::LongStream {
                items,
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::LongStreamSkip => {
            let n = pop_long!().max(0) as usize;
            let sh = pop_ref_handle!("LongStream.skip null");
            let items = match arena.get_mut(sh) {
                Some(ArenaPayload::LongStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("LongStream consumed or invalid")),
            };
            let out = if n >= items.len() {
                Vec::new()
            } else {
                items[n..].to_vec()
            };
            let h = arena.alloc(ArenaPayload::LongStream {
                items: out,
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::LongStreamFindFirst => {
            let sh = pop_ref_handle!("LongStream.findFirst null");
            let first = match arena.get_mut(sh) {
                Some(ArenaPayload::LongStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    items.first().copied()
                }
                _ => return Err(VmError::TypeMismatch("LongStream consumed or invalid")),
            };
            let h = arena.alloc_optional(first.map(WideValue::Long))?;
            push!(WideValue::Ref(h));
        }
        // --- DoubleStream ---
        RuntimeStdOp::DoubleStreamEmpty => {
            let h = arena.alloc(ArenaPayload::DoubleStream {
                items: Vec::new(),
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::DoubleStreamOf1 => {
            let v = pop_double!();
            let h = arena.alloc(ArenaPayload::DoubleStream {
                items: vec![v],
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::DoubleStreamOfArray => {
            let ah = pop_ref_handle!("DoubleStream.of(double[]) null");
            let items: Vec<f64> = match arena.get(ah) {
                Some(ArenaPayload::Array { elements, .. }) => elements
                    .iter()
                    .map(|e| match e {
                        WideValue::Double(d) => *d,
                        _ => 0.0,
                    })
                    .collect(),
                _ => return Err(VmError::TypeMismatch("expected double[]")),
            };
            let h = arena.alloc(ArenaPayload::DoubleStream {
                items,
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::DoubleStreamMap => {
            let f = pop!();
            let sh = pop_ref_handle!("DoubleStream.map null");
            let items = match arena.get_mut(sh) {
                Some(ArenaPayload::DoubleStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("DoubleStream consumed or invalid")),
            };
            let mut out = Vec::with_capacity(items.len());
            for v in items {
                match invoke_arena_lambda(
                    &f,
                    None,
                    &[WideValue::Double(v)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )? {
                    Some(WideValue::Double(r)) => out.push(r),
                    _ => return Err(VmError::TypeMismatch("DoubleUnaryOperator expected double")),
                }
            }
            let h = arena.alloc(ArenaPayload::DoubleStream {
                items: out,
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::DoubleStreamFilter => {
            let pred = pop!();
            let sh = pop_ref_handle!("DoubleStream.filter null");
            let items = match arena.get_mut(sh) {
                Some(ArenaPayload::DoubleStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("DoubleStream consumed or invalid")),
            };
            let mut out = Vec::new();
            for v in items {
                if matches!(
                    invoke_arena_lambda(
                        &pred,
                        None,
                        &[WideValue::Double(v)],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?,
                    Some(WideValue::Int(i)) if i != 0
                ) {
                    out.push(v);
                }
            }
            let h = arena.alloc(ArenaPayload::DoubleStream {
                items: out,
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::DoubleStreamBoxed => {
            let sh = pop_ref_handle!("DoubleStream.boxed null");
            let items = match arena.get_mut(sh) {
                Some(ArenaPayload::DoubleStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("DoubleStream consumed or invalid")),
            };
            let mut boxed = Vec::with_capacity(items.len());
            for v in items {
                boxed.push(WideValue::Ref(
                    arena.alloc_boxed("java/lang/Double", WideValue::Double(v))?,
                ));
            }
            let h = arena.alloc_stream(boxed)?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::DoubleStreamMapToObj => {
            let f = pop!();
            let sh = pop_ref_handle!("DoubleStream.mapToObj null");
            let items = match arena.get_mut(sh) {
                Some(ArenaPayload::DoubleStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("DoubleStream consumed or invalid")),
            };
            let mut out = Vec::with_capacity(items.len());
            for v in items {
                let r = invoke_arena_lambda(
                    &f,
                    None,
                    &[WideValue::Double(v)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?
                .unwrap_or(WideValue::Ref(0));
                out.push(r);
            }
            let h = arena.alloc_stream(out)?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::DoubleStreamSum => {
            let sh = pop_ref_handle!("DoubleStream.sum null");
            let sum: f64 = match arena.get_mut(sh) {
                Some(ArenaPayload::DoubleStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    items.iter().copied().sum()
                }
                _ => return Err(VmError::TypeMismatch("DoubleStream consumed or invalid")),
            };
            push!(WideValue::Double(sum));
        }
        RuntimeStdOp::DoubleStreamCount => {
            let sh = pop_ref_handle!("DoubleStream.count null");
            let len: i64 = match arena.get_mut(sh) {
                Some(ArenaPayload::DoubleStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    items.len() as i64
                }
                _ => return Err(VmError::TypeMismatch("DoubleStream consumed or invalid")),
            };
            push!(WideValue::Long(len));
        }
        RuntimeStdOp::DoubleStreamToArray => {
            let sh = pop_ref_handle!("DoubleStream.toArray null");
            let items = match arena.get_mut(sh) {
                Some(ArenaPayload::DoubleStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("DoubleStream consumed or invalid")),
            };
            let ah = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Double,
                element_class: None,
                elements: items.into_iter().map(WideValue::Double).collect(),
            })?;
            push!(WideValue::Ref(ah));
        }
        RuntimeStdOp::DoubleStreamMatch(mode) => {
            let pred = pop!();
            let sh = pop_ref_handle!("DoubleStream.*Match null");
            let items = match arena.get_mut(sh) {
                Some(ArenaPayload::DoubleStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("DoubleStream consumed or invalid")),
            };
            let mut ans = mode != 0;
            for v in items {
                let ok = matches!(
                    invoke_arena_lambda(
                        &pred,
                        None,
                        &[WideValue::Double(v)],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?,
                    Some(WideValue::Int(i)) if i != 0
                );
                if mode == 0 && ok {
                    ans = true;
                    break;
                } else if (mode == 1 && !ok) || (mode == 2 && ok) {
                    ans = false;
                    break;
                }
            }
            push!(WideValue::Int(i32::from(ans)));
        }
        RuntimeStdOp::DoubleStreamForEach => {
            let cons = pop!();
            let sh = pop_ref_handle!("DoubleStream.forEach null");
            let items = match arena.get_mut(sh) {
                Some(ArenaPayload::DoubleStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("DoubleStream consumed or invalid")),
            };
            for v in items {
                invoke_arena_lambda(
                    &cons,
                    None,
                    &[WideValue::Double(v)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?;
            }
        }
        RuntimeStdOp::DoubleStreamDistinct => {
            let sh = pop_ref_handle!("DoubleStream.distinct null");
            let items = match arena.get_mut(sh) {
                Some(ArenaPayload::DoubleStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("DoubleStream consumed or invalid")),
            };
            let mut uniq: Vec<f64> = Vec::new();
            for v in items {
                if !uniq.iter().any(|x| x.to_bits() == v.to_bits()) {
                    uniq.push(v);
                }
            }
            let h = arena.alloc(ArenaPayload::DoubleStream {
                items: uniq,
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::DoubleStreamSorted => {
            let sh = pop_ref_handle!("DoubleStream.sorted null");
            let mut items = match arena.get_mut(sh) {
                Some(ArenaPayload::DoubleStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("DoubleStream consumed or invalid")),
            };
            items.sort_by(|a, b| a.total_cmp(b));
            let h = arena.alloc(ArenaPayload::DoubleStream {
                items,
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::DoubleStreamLimit => {
            let n = pop_long!().max(0) as usize;
            let sh = pop_ref_handle!("DoubleStream.limit null");
            let mut items = match arena.get_mut(sh) {
                Some(ArenaPayload::DoubleStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("DoubleStream consumed or invalid")),
            };
            items.truncate(n);
            let h = arena.alloc(ArenaPayload::DoubleStream {
                items,
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::DoubleStreamSkip => {
            let n = pop_long!().max(0) as usize;
            let sh = pop_ref_handle!("DoubleStream.skip null");
            let items = match arena.get_mut(sh) {
                Some(ArenaPayload::DoubleStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    std::mem::take(items)
                }
                _ => return Err(VmError::TypeMismatch("DoubleStream consumed or invalid")),
            };
            let out = if n >= items.len() {
                Vec::new()
            } else {
                items[n..].to_vec()
            };
            let h = arena.alloc(ArenaPayload::DoubleStream {
                items: out,
                consumed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::DoubleStreamFindFirst => {
            let sh = pop_ref_handle!("DoubleStream.findFirst null");
            let first = match arena.get_mut(sh) {
                Some(ArenaPayload::DoubleStream { items, consumed }) if !*consumed => {
                    *consumed = true;
                    items.first().copied()
                }
                _ => return Err(VmError::TypeMismatch("DoubleStream consumed or invalid")),
            };
            let h = arena.alloc_optional(first.map(WideValue::Double))?;
            push!(WideValue::Ref(h));
        }
        // --- Guava BiMap ---
        RuntimeStdOp::HashBiMapCreate0 => {
            let h = arena.alloc_map("com/google/common/collect/HashBiMap", Vec::new())?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::HashBiMapCreate1 => {
            let _cap = pop_int!();
            let h = arena.alloc_map("com/google/common/collect/HashBiMap", Vec::new())?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::HashBiMapCreateMap => {
            let mh = pop_ref_handle!("HashBiMap.create(Map) null");
            let entries = match arena.get(mh) {
                Some(ArenaPayload::Map { entries, .. }) => entries.clone(),
                _ => return Err(VmError::TypeMismatch("expected Map")),
            };
            let h = arena.alloc_map("com/google/common/collect/HashBiMap", entries)?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::BiMapInverse => {
            let mh = pop_ref_handle!("BiMap.inverse on null");
            let inv: Vec<(WideValue, WideValue)> = match arena.get(mh) {
                Some(ArenaPayload::Map { entries, .. }) => {
                    entries.iter().map(|(k, v)| (v.clone(), k.clone())).collect()
                }
                _ => return Err(VmError::TypeMismatch("expected BiMap")),
            };
            let h = arena.alloc_map("com/google/common/collect/HashBiMap", inv)?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::BiMapForcePut => {
            let val = pop!();
            let key = pop!();
            let mh = pop_ref_handle!("BiMap.forcePut on null");
            let prev = match arena.get(mh) {
                Some(ArenaPayload::Map { entries, .. }) => entries
                    .iter()
                    .find(|(ek, _)| wide_values_equal(ek, &key, arena))
                    .map(|(_, v)| v.clone())
                    .unwrap_or(WideValue::Ref(0)),
                _ => return Err(VmError::TypeMismatch("expected BiMap")),
            };
            let filtered: Vec<(WideValue, WideValue)> = match arena.get(mh) {
                Some(ArenaPayload::Map { entries, .. }) => entries
                    .iter()
                    .filter(|(ek, ev)| {
                        !wide_values_equal(ek, &key, arena) && !wide_values_equal(ev, &val, arena)
                    })
                    .cloned()
                    .collect(),
                _ => Vec::new(),
            };
            if let Some(ArenaPayload::Map { entries, .. }) = arena.get_mut(mh) {
                *entries = filtered;
                entries.push((key, val));
            }
            push!(prev);
        }
        RuntimeStdOp::BiMapValues => {
            let mh = pop_ref_handle!("BiMap.values on null");
            let vals: Vec<WideValue> = match arena.get(mh) {
                Some(ArenaPayload::Map { entries, .. }) => {
                    entries.iter().map(|(_, v)| v.clone()).collect()
                }
                _ => return Err(VmError::TypeMismatch("expected BiMap")),
            };
            let h = arena.alloc_set("java/util/LinkedHashSet", vals)?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::ImmutableBiMapOf0 => {
            let h = arena.alloc_map("com/google/common/collect/ImmutableBiMap", Vec::new())?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::ImmutableBiMapOf2 => {
            let v = pop!();
            let k = pop!();
            let h = arena.alloc_map("com/google/common/collect/ImmutableBiMap", vec![(k, v)])?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::ImmutableBiMapCopyOf => {
            let mh = pop_ref_handle!("ImmutableBiMap.copyOf null");
            let entries = match arena.get(mh) {
                Some(ArenaPayload::Map { entries, .. }) => entries.clone(),
                _ => return Err(VmError::TypeMismatch("expected Map")),
            };
            let h = arena.alloc_map("com/google/common/collect/ImmutableBiMap", entries)?;
            push!(WideValue::Ref(h));
        }
        // --- Kotlin ClassToken / KClass ---
        RuntimeStdOp::KotlinGetOrCreateKClass | RuntimeStdOp::KotlinGetJavaClass => {
            let tok = pop!();
            push!(tok);
        }
        RuntimeStdOp::KotlinKClassSimpleName => {
            let ch = pop_ref_handle!("KClass.getSimpleName null");
            let name = match arena.get(ch) {
                Some(ArenaPayload::ClassToken { class }) => class
                    .rsplit(&['/', '$'][..])
                    .next()
                    .unwrap_or(class)
                    .to_string(),
                _ => return Err(VmError::TypeMismatch("expected KClass/ClassToken")),
            };
            push!(WideValue::Str(name));
        }
        RuntimeStdOp::KotlinKClassQualifiedName => {
            let ch = pop_ref_handle!("KClass.getQualifiedName null");
            let name = match arena.get(ch) {
                Some(ArenaPayload::ClassToken { class }) => {
                    class.replace(['/', '$'], ".")
                }
                _ => return Err(VmError::TypeMismatch("expected KClass/ClassToken")),
            };
            push!(WideValue::Str(name));
        }
        RuntimeStdOp::KotlinKClassIsInstance => {
            let obj = pop!();
            let ch = pop_ref_handle!("KClass.isInstance null");
            let target = match arena.get(ch) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => return Err(VmError::TypeMismatch("expected KClass/ClassToken")),
            };
            let ok = match resolve_runtime_class(&obj, arena, host) {
                Some(actual) => is_assignable_in_arena(&actual, &target, None, arena),
                None => false,
            };
            push!(WideValue::Int(i32::from(ok)));
        }
        RuntimeStdOp::KotlinRenderLambda => {
            let lam = pop!();
            push!(WideValue::Str(wide_value_to_string(&lam, arena)));
        }
        RuntimeStdOp::KotlinPropPassthrough => {
            let p = pop!();
            push!(p);
        }
        _ => {
            return super::execute_runtime_std_op_callbacks::execute_runtime_std_op_callbacks(
                op, stack, slots, max_stack, caller, host, fuel, executed, arena, depth,
            );
        }
    }
    Ok(())
}
