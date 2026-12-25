// SPDX-License-Identifier: LGPL-3.0-or-later
#![allow(unused_macros)]
//! Pure-JDK opcode execution, part 2: the bounded hook-local Stream/IntStream/Collectors/
//! Comparator/lambda families, the logger sink, and Mixin `CallbackInfo`.

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_pure_jdk_op_streams(
    op: PureJdkOp,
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
        ($v:expr) => {{
            let val: WideValue = $v;
            let width = val.ty().slot_width();
            if *slots + width > max_stack {
                return Err(VmError::VerifyStackOverflow { offset: 0 });
            }
            *slots += width;
            stack.push(val);
        }};
    }
    macro_rules! push_str_bounded {
        ($s:expr) => {{
            let s: String = $s;
            if s.len() > MAX_STRING_LEN {
                return Err(VmError::StringTooLong {
                    len: s.len(),
                    max: MAX_STRING_LEN,
                });
            }
            push!(WideValue::Str(s));
        }};
    }

    match op {
        // --- Bounded hook-local Stream / IntStream / Collectors / Comparator / Lambda ops ---
        PureJdkOp::CollectionStream => {
            let col = pop!();
            let items = extract_collection_items(&col, arena)?;
            let h = arena.alloc_stream(items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamEmpty => {
            let h = arena.alloc_stream(Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamOf1 => {
            let v = pop!();
            let h = arena.alloc_stream(vec![v])?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamOfNullable => {
            let v = pop!();
            let items = if matches!(v, WideValue::Ref(0)) {
                Vec::new()
            } else {
                vec![v]
            };
            let h = arena.alloc_stream(items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamOfArray | PureJdkOp::ArraysStreamObj => {
            let arr_h = pop_ref_handle!("Stream.of/Arrays.stream on null array");
            let items = match arena.get(arr_h) {
                Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                _ => return Err(VmError::TypeMismatch("Stream.of/Arrays.stream requires array")),
            };
            let h = arena.alloc_stream(items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamConcat => {
            let b_h = pop_ref_handle!("Stream.concat second stream null");
            let a_h = pop_ref_handle!("Stream.concat first stream null");
            let mut items = take_stream_items(a_h, arena)?;
            let b_items = take_stream_items(b_h, arena)?;
            if items.len() + b_items.len() > MAX_ARENA_ARRAY_LEN {
                return Err(VmError::ArenaExhausted("arena stream element cap"));
            }
            items.extend(b_items);
            let h = arena.alloc_stream(items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::IntStreamEmpty => {
            let h = arena.alloc_int_stream(Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::ArraysStreamInt | PureJdkOp::IntStreamOfArray => {
            let arr_h = pop_ref_handle!("IntStream.of/Arrays.stream on null int[]");
            let elems = match arena.get(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Int,
                    elements,
                    ..
                }) => elements
                    .iter()
                    .map(|v| match v {
                        WideValue::Int(x) => Ok(*x),
                        _ => Err(VmError::TypeMismatch("int[] element not Int")),
                    })
                    .collect::<Result<Vec<i32>, _>>()?,
                _ => return Err(VmError::TypeMismatch("IntStream requires int[]")),
            };
            let h = arena.alloc_int_stream(elems)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::IntStreamRange | PureJdkOp::IntStreamRangeClosed => {
            let end = pop_int!();
            let start = pop_int!();
            let inclusive = matches!(op, PureJdkOp::IntStreamRangeClosed);
            let mut items = Vec::new();
            let mut cur = start;
            while (inclusive && cur <= end) || (!inclusive && cur < end) {
                if items.len() >= MAX_ARENA_ARRAY_LEN {
                    return Err(VmError::ArenaExhausted("arena int-stream element cap"));
                }
                items.push(cur);
                if cur == i32::MAX {
                    break;
                }
                cur += 1;
            }
            let h = arena.alloc_int_stream(items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamMap => {
            let func = pop!();
            let sh = pop_ref_handle!("Stream.map on null");
            let items = take_stream_items(sh, arena)?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let mapped = invoke_arena_lambda(
                    &func,
                    None,
                    &[item],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?
                .ok_or(VmError::TypeMismatch("Stream.map lambda returned void"))?;
                out.push(mapped);
            }
            let h = arena.alloc_stream(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamFilter => {
            let pred = pop!();
            let sh = pop_ref_handle!("Stream.filter on null");
            let items = take_stream_items(sh, arena)?;
            let mut out = Vec::new();
            for item in items {
                let keep = match invoke_arena_lambda(
                    &pred,
                    None,
                    std::slice::from_ref(&item),
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )? {
                    Some(WideValue::Int(b)) => b != 0,
                    _ => return Err(VmError::TypeMismatch("Stream.filter predicate non-boolean")),
                };
                if keep {
                    out.push(item);
                }
            }
            let h = arena.alloc_stream(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamFlatMap => {
            let func = pop!();
            let sh = pop_ref_handle!("Stream.flatMap on null");
            let items = take_stream_items(sh, arena)?;
            let mut out = Vec::new();
            for item in items {
                let sub = invoke_arena_lambda(
                    &func,
                    None,
                    &[item],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?
                .ok_or(VmError::TypeMismatch("Stream.flatMap lambda returned void"))?;
                if let WideValue::Ref(sub_h) = sub {
                    if sub_h != 0 {
                        let sub_items = take_stream_items(sub_h, arena)?;
                        if out.len() + sub_items.len() > MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("arena stream element cap"));
                        }
                        out.extend(sub_items);
                    }
                }
            }
            let h = arena.alloc_stream(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamPeek => {
            let consumer = pop!();
            let sh = pop_ref_handle!("Stream.peek on null");
            let items = take_stream_items(sh, arena)?;
            for item in &items {
                invoke_arena_lambda(
                    &consumer,
                    None,
                    std::slice::from_ref(item),
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?;
            }
            let h = arena.alloc_stream(items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamDistinct => {
            let sh = pop_ref_handle!("Stream.distinct on null");
            let items = take_stream_items(sh, arena)?;
            let mut out = Vec::new();
            for item in items {
                if !out.iter().any(|x| wide_values_equal(x, &item, arena)) {
                    out.push(item);
                }
            }
            let h = arena.alloc_stream(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamLimit => {
            let max_n = pop_long!();
            let sh = pop_ref_handle!("Stream.limit on null");
            if max_n < 0 {
                return Err(VmError::TypeMismatch("Stream.limit negative size"));
            }
            let mut items = take_stream_items(sh, arena)?;
            items.truncate((max_n as usize).min(MAX_ARENA_ARRAY_LEN));
            let h = arena.alloc_stream(items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamSkip => {
            let skip_n = pop_long!();
            let sh = pop_ref_handle!("Stream.skip on null");
            if skip_n < 0 {
                return Err(VmError::TypeMismatch("Stream.skip negative size"));
            }
            let items = take_stream_items(sh, arena)?;
            let skip = (skip_n as usize).min(items.len());
            let h = arena.alloc_stream(items.into_iter().skip(skip).collect())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamSorted0 | PureJdkOp::StreamSorted1 => {
            let cmp = if matches!(op, PureJdkOp::StreamSorted1) {
                Some(pop!())
            } else {
                None
            };
            let sh = pop_ref_handle!("Stream.sorted on null");
            let mut items = take_stream_items(sh, arena)?;
            // Insertion sort preserves stability and cleanly propagates comparator VmErrors.
            for i in 1..items.len() {
                let mut j = i;
                while j > 0 {
                    let ord = compare_wide_values(
                        &items[j - 1],
                        &items[j],
                        cmp.as_ref(),
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?;
                    if ord == std::cmp::Ordering::Greater {
                        items.swap(j - 1, j);
                        j -= 1;
                    } else {
                        break;
                    }
                }
            }
            let h = arena.alloc_stream(items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamMapToInt => {
            let func = pop!();
            let sh = pop_ref_handle!("Stream.mapToInt on null");
            let items = take_stream_items(sh, arena)?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match invoke_arena_lambda(
                    &func,
                    None,
                    &[item],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )? {
                    Some(WideValue::Int(v)) => out.push(v),
                    _ => return Err(VmError::TypeMismatch("Stream.mapToInt returned non-int")),
                }
            }
            let h = arena.alloc_int_stream(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamToList => {
            let sh = pop_ref_handle!("Stream.toList on null");
            let items = take_stream_items(sh, arena)?;
            let h = arena.alloc_list("java/util/List", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamCollect => {
            let col_h = pop_ref_handle!("Stream.collect null collector");
            let sh = pop_ref_handle!("Stream.collect on null stream");
            let kind = match arena.get(col_h) {
                Some(ArenaPayload::Collector { kind }) => kind.clone(),
                _ => return Err(VmError::TypeMismatch("Stream.collect requires hook-local Collector")),
            };
            let items = take_stream_items(sh, arena)?;
            match kind {
                StreamCollectorKind::ToList => {
                    let h = arena.alloc_list("java/util/ArrayList", items)?;
                    push!(WideValue::Ref(h));
                }
                StreamCollectorKind::ToUnmodifiableList => {
                    let h = arena.alloc_list("java/util/List", items)?;
                    push!(WideValue::Ref(h));
                }
                StreamCollectorKind::ToSet | StreamCollectorKind::ToUnmodifiableSet => {
                    let mut uniq = Vec::new();
                    for item in items {
                        if !uniq.iter().any(|x| wide_values_equal(x, &item, arena)) {
                            uniq.push(item);
                        }
                    }
                    let cls = if matches!(kind, StreamCollectorKind::ToSet) {
                        "java/util/HashSet"
                    } else {
                        "java/util/Set"
                    };
                    let h = arena.alloc_set(cls, uniq)?;
                    push!(WideValue::Ref(h));
                }
                StreamCollectorKind::Joining {
                    delimiter,
                    prefix,
                    suffix,
                } => {
                    let mut out = prefix;
                    for (idx, item) in items.iter().enumerate() {
                        if idx > 0 {
                            out.push_str(&delimiter);
                        }
                        out.push_str(&extract_char_sequence(item, arena)?);
                        if out.len() > MAX_STRING_LEN {
                            return Err(VmError::StringTooLong {
                                len: out.len(),
                                max: MAX_STRING_LEN,
                            });
                        }
                    }
                    out.push_str(&suffix);
                    push_str_bounded!(out);
                }
                StreamCollectorKind::ToMap {
                    key_fn,
                    val_fn,
                    merge_fn,
                } => {
                    let mut entries: Vec<(WideValue, WideValue)> = Vec::new();
                    for item in items {
                        let k = invoke_arena_lambda(
                            &key_fn,
                            None,
                            std::slice::from_ref(&item),
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth,
                        )?
                        .ok_or(VmError::TypeMismatch("Collectors.toMap keyFn returned void"))?;
                        let v = invoke_arena_lambda(
                            &val_fn,
                            None,
                            &[item],
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth,
                        )?
                        .ok_or(VmError::TypeMismatch("Collectors.toMap valFn returned void"))?;
                        if let Some(pos) =
                            entries.iter().position(|(ek, _)| wide_values_equal(ek, &k, arena))
                        {
                            let Some(ref mfn) = merge_fn else {
                                return Err(VmError::TypeMismatch(
                                    "Collectors.toMap duplicate key without merge function",
                                ));
                            };
                            let old_v = entries[pos].1.clone();
                            let merged = invoke_arena_lambda(
                                mfn,
                                None,
                                &[old_v, v],
                                caller,
                                host,
                                fuel,
                                executed,
                                arena,
                                depth,
                            )?
                            .ok_or(VmError::TypeMismatch("Collectors.toMap mergeFn returned void"))?;
                            entries[pos].1 = merged;
                        } else {
                            if entries.len() >= MAX_ARENA_ARRAY_LEN {
                                return Err(VmError::ArenaExhausted("arena map entry cap"));
                            }
                            entries.push((k, v));
                        }
                    }
                    let h = arena.alloc_map("java/util/HashMap", entries)?;
                    push!(WideValue::Ref(h));
                }
                StreamCollectorKind::GroupingBy {
                    classifier,
                    downstream,
                } => {
                    let mut groups: Vec<(WideValue, Vec<WideValue>)> = Vec::new();
                    for item in items {
                        let key = invoke_arena_lambda(
                            &classifier,
                            None,
                            std::slice::from_ref(&item),
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth,
                        )?
                        .ok_or(VmError::TypeMismatch(
                            "Collectors.groupingBy classifier returned void",
                        ))?;
                        if let Some(pos) = groups
                            .iter()
                            .position(|(gk, _)| wide_values_equal(gk, &key, arena))
                        {
                            if groups[pos].1.len() >= MAX_ARENA_ARRAY_LEN {
                                return Err(VmError::ArenaExhausted("groupingBy bucket cap"));
                            }
                            groups[pos].1.push(item);
                        } else {
                            if groups.len() >= MAX_ARENA_ARRAY_LEN {
                                return Err(VmError::ArenaExhausted("groupingBy map cap"));
                            }
                            groups.push((key, vec![item]));
                        }
                    }
                    let mut entries: Vec<(WideValue, WideValue)> = Vec::with_capacity(groups.len());
                    for (key, bucket) in groups {
                        let val = if let Some(ref ds) = downstream {
                            run_stream_collector(
                                ds, bucket, caller, host, fuel, executed, arena, depth,
                            )?
                        } else {
                            WideValue::Ref(arena.alloc_list("java/util/ArrayList", bucket)?)
                        };
                        entries.push((key, val));
                    }
                    let h = arena.alloc_map("java/util/HashMap", entries)?;
                    push!(WideValue::Ref(h));
                }
                StreamCollectorKind::Mapping { mapper, downstream } => {
                    let mut mapped: Vec<WideValue> = Vec::with_capacity(items.len());
                    for item in items {
                        let m = invoke_arena_lambda(
                            &mapper,
                            None,
                            &[item],
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth,
                        )?
                        .ok_or(VmError::TypeMismatch("Collectors.mapping returned void"))?;
                        mapped.push(m);
                    }
                    let res = run_stream_collector(
                        &downstream,
                        mapped,
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?;
                    push!(res);
                }
                StreamCollectorKind::PartitioningBy { predicate } => {
                    let mut trues: Vec<WideValue> = Vec::new();
                    let mut falses: Vec<WideValue> = Vec::new();
                    for item in items {
                        let keep = invoke_arena_lambda(
                            &predicate,
                            None,
                            std::slice::from_ref(&item),
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth,
                        )?;
                        if matches!(keep, Some(WideValue::Int(i)) if i != 0) {
                            trues.push(item);
                        } else {
                            falses.push(item);
                        }
                    }
                    let kt = WideValue::Ref(arena.alloc_boxed("java/lang/Boolean", WideValue::Int(1))?);
                    let kf = WideValue::Ref(arena.alloc_boxed("java/lang/Boolean", WideValue::Int(0))?);
                    let lt = WideValue::Ref(arena.alloc_list("java/util/ArrayList", trues)?);
                    let lf = WideValue::Ref(arena.alloc_list("java/util/ArrayList", falses)?);
                    let h = arena.alloc_map("java/util/HashMap", vec![(kt, lt), (kf, lf)])?;
                    push!(WideValue::Ref(h));
                }
                StreamCollectorKind::Counting => {
                    let h = arena.alloc_boxed("java/lang/Long", WideValue::Long(items.len() as i64))?;
                    push!(WideValue::Ref(h));
                }
                StreamCollectorKind::CollectingAndThen {
                    downstream,
                    finisher,
                } => {
                    let mid = run_stream_collector(
                        &downstream,
                        items,
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth + 1,
                    )?;
                    let res = invoke_arena_lambda(
                        &finisher,
                        None,
                        &[mid],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth + 1,
                    )?
                    .unwrap_or(WideValue::Ref(0));
                    push!(res);
                }
                StreamCollectorKind::Custom {
                    supplier,
                    accumulator,
                    finisher,
                } => {
                    let mut acc = invoke_arena_lambda(
                        &supplier,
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
                    for item in items {
                        invoke_arena_lambda(
                            &accumulator,
                            None,
                            &[acc.clone(), item],
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth + 1,
                        )?;
                    }
                    if let Some(fin) = finisher {
                        acc = invoke_arena_lambda(
                            &fin,
                            None,
                            &[acc],
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth + 1,
                        )?
                        .unwrap_or(WideValue::Ref(0));
                    }
                    push!(acc);
                }
            }
        }
        PureJdkOp::StreamForEach => {
            let consumer = pop!();
            let sh = pop_ref_handle!("Stream.forEach on null");
            let items = take_stream_items(sh, arena)?;
            for item in items {
                invoke_arena_lambda(
                    &consumer,
                    None,
                    &[item],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?;
            }
        }
        PureJdkOp::StreamFindFirst => {
            let sh = pop_ref_handle!("Stream.findFirst on null");
            let items = take_stream_items(sh, arena)?;
            let first = items.into_iter().next().filter(|v| !matches!(v, WideValue::Ref(0)));
            let h = arena.alloc_optional(first)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamAnyMatch | PureJdkOp::StreamAllMatch | PureJdkOp::StreamNoneMatch => {
            let pred = pop!();
            let sh = pop_ref_handle!("Stream.*Match on null");
            let items = take_stream_items(sh, arena)?;
            let result = match op {
                PureJdkOp::StreamAnyMatch => {
                    let mut matched = false;
                    for item in items {
                        match invoke_arena_lambda(
                            &pred,
                            None,
                            &[item],
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth,
                        )? {
                            Some(WideValue::Int(b)) if b != 0 => {
                                matched = true;
                                break;
                            }
                            Some(WideValue::Int(_)) => {}
                            _ => return Err(VmError::TypeMismatch("Stream.anyMatch predicate non-boolean")),
                        }
                    }
                    matched
                }
                PureJdkOp::StreamAllMatch => {
                    let mut all = true;
                    for item in items {
                        match invoke_arena_lambda(
                            &pred,
                            None,
                            &[item],
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth,
                        )? {
                            Some(WideValue::Int(0)) => {
                                all = false;
                                break;
                            }
                            Some(WideValue::Int(_)) => {}
                            _ => return Err(VmError::TypeMismatch("Stream.allMatch predicate non-boolean")),
                        }
                    }
                    all
                }
                _ => {
                    let mut none = true;
                    for item in items {
                        match invoke_arena_lambda(
                            &pred,
                            None,
                            &[item],
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth,
                        )? {
                            Some(WideValue::Int(b)) if b != 0 => {
                                none = false;
                                break;
                            }
                            Some(WideValue::Int(_)) => {}
                            _ => return Err(VmError::TypeMismatch("Stream.noneMatch predicate non-boolean")),
                        }
                    }
                    none
                }
            };
            push!(WideValue::Int(i32::from(result)));
        }
        PureJdkOp::StreamCount => {
            let sh = pop_ref_handle!("Stream.count on null");
            let items = take_stream_items(sh, arena)?;
            push!(WideValue::Long(items.len() as i64));
        }
        PureJdkOp::StreamToArray0 => {
            let sh = pop_ref_handle!("Stream.toArray on null");
            let items = take_stream_items(sh, arena)?;
            let h = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Ref,
                element_class: Some("java/lang/Object".to_string()),
                elements: items,
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamToArrayTyped => {
            let gen_fn = pop!();
            let sh = pop_ref_handle!("Stream.toArray(IntFunction) on null");
            let items = take_stream_items(sh, arena)?;
            let len = items.len() as i32;
            let arr_val = invoke_arena_lambda(
                &gen_fn,
                None,
                &[WideValue::Int(len)],
                caller,
                host,
                fuel,
                executed,
                arena,
                depth,
            )?
            .ok_or(VmError::TypeMismatch("Stream.toArray generator returned void"))?;
            let WideValue::Ref(arr_h) = arr_val else {
                return Err(VmError::TypeMismatch("Stream.toArray generator returned non-array"));
            };
            match arena.get_mut(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    elements,
                    ..
                }) => {
                    *elements = items;
                }
                _ => return Err(VmError::TypeMismatch("Stream.toArray generator returned non-Object[]")),
            }
            push!(WideValue::Ref(arr_h));
        }
        PureJdkOp::StreamReduce1 => {
            let op_fn = pop!();
            let sh = pop_ref_handle!("Stream.reduce on null");
            let mut it = take_stream_items(sh, arena)?.into_iter();
            let acc = match it.next() {
                None => None,
                Some(mut cur) => {
                    for next in it {
                        cur = invoke_arena_lambda(
                            &op_fn,
                            None,
                            &[cur, next],
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth,
                        )?
                        .ok_or(VmError::TypeMismatch("Stream.reduce returned void"))?;
                    }
                    if matches!(cur, WideValue::Ref(0)) {
                        None
                    } else {
                        Some(cur)
                    }
                }
            };
            let h = arena.alloc_optional(acc)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StreamReduce2 => {
            let op_fn = pop!();
            let mut acc = pop!();
            let sh = pop_ref_handle!("Stream.reduce(id, op) on null");
            let items = take_stream_items(sh, arena)?;
            for item in items {
                acc = invoke_arena_lambda(
                    &op_fn,
                    None,
                    &[acc, item],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?
                .ok_or(VmError::TypeMismatch("Stream.reduce returned void"))?;
            }
            push!(acc);
        }
        PureJdkOp::StreamMinMax(is_max) => {
            let cmp = pop!();
            let sh = pop_ref_handle!("Stream.min/max on null");
            let mut it = take_stream_items(sh, arena)?.into_iter();
            let best = match it.next() {
                None => None,
                Some(mut cur) => {
                    for item in it {
                        let ord = compare_wide_values(
                            &item,
                            &cur,
                            Some(&cmp),
                            caller,
                            host,
                            fuel,
                            executed,
                            arena,
                            depth,
                        )?;
                        let better = if is_max {
                            ord == std::cmp::Ordering::Greater
                        } else {
                            ord == std::cmp::Ordering::Less
                        };
                        if better {
                            cur = item;
                        }
                    }
                    Some(cur)
                }
            };
            let h = arena.alloc_optional(best)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::IntStreamMap => {
            let func = pop!();
            let sh = pop_ref_handle!("IntStream.map on null");
            let items = take_int_stream_items(sh, arena)?;
            let mut out = Vec::with_capacity(items.len());
            for x in items {
                match invoke_arena_lambda(
                    &func,
                    None,
                    &[WideValue::Int(x)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )? {
                    Some(WideValue::Int(v)) => out.push(v),
                    _ => return Err(VmError::TypeMismatch("IntStream.map returned non-int")),
                }
            }
            let h = arena.alloc_int_stream(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::IntStreamFilter => {
            let pred = pop!();
            let sh = pop_ref_handle!("IntStream.filter on null");
            let items = take_int_stream_items(sh, arena)?;
            let mut out = Vec::new();
            for x in items {
                match invoke_arena_lambda(
                    &pred,
                    None,
                    &[WideValue::Int(x)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )? {
                    Some(WideValue::Int(b)) if b != 0 => out.push(x),
                    Some(WideValue::Int(_)) => {}
                    _ => return Err(VmError::TypeMismatch("IntStream.filter returned non-boolean")),
                }
            }
            let h = arena.alloc_int_stream(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::IntStreamBoxed => {
            let sh = pop_ref_handle!("IntStream.boxed on null");
            let items = take_int_stream_items(sh, arena)?;
            let mut boxed = Vec::with_capacity(items.len());
            for x in items {
                let bh = arena.alloc_boxed("java/lang/Integer", WideValue::Int(x))?;
                boxed.push(WideValue::Ref(bh));
            }
            let h = arena.alloc_stream(boxed)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::IntStreamMapToObj => {
            let func = pop!();
            let sh = pop_ref_handle!("IntStream.mapToObj on null");
            let items = take_int_stream_items(sh, arena)?;
            let mut out = Vec::with_capacity(items.len());
            for x in items {
                let v = invoke_arena_lambda(
                    &func,
                    None,
                    &[WideValue::Int(x)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?
                .ok_or(VmError::TypeMismatch("IntStream.mapToObj returned void"))?;
                out.push(v);
            }
            let h = arena.alloc_stream(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::IntStreamSum => {
            let sh = pop_ref_handle!("IntStream.sum on null");
            let items = take_int_stream_items(sh, arena)?;
            let sum = items.into_iter().fold(0i32, i32::wrapping_add);
            push!(WideValue::Int(sum));
        }
        PureJdkOp::IntStreamCount => {
            let sh = pop_ref_handle!("IntStream.count on null");
            let items = take_int_stream_items(sh, arena)?;
            push!(WideValue::Long(items.len() as i64));
        }
        PureJdkOp::IntStreamToArray => {
            let sh = pop_ref_handle!("IntStream.toArray on null");
            let items = take_int_stream_items(sh, arena)?;
            let h = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Int,
                element_class: None,
                elements: items.into_iter().map(WideValue::Int).collect(),
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::IntStreamAnyMatch
        | PureJdkOp::IntStreamAllMatch
        | PureJdkOp::IntStreamNoneMatch => {
            let pred = pop!();
            let sh = pop_ref_handle!("IntStream.*Match on null");
            let items = take_int_stream_items(sh, arena)?;
            let mut res = !matches!(op, PureJdkOp::IntStreamAnyMatch);
            for x in items {
                let b = match invoke_arena_lambda(
                    &pred,
                    None,
                    &[WideValue::Int(x)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )? {
                    Some(WideValue::Int(v)) => v != 0,
                    _ => return Err(VmError::TypeMismatch("IntStream.*Match non-boolean")),
                };
                match op {
                    PureJdkOp::IntStreamAnyMatch if b => {
                        res = true;
                        break;
                    }
                    PureJdkOp::IntStreamAllMatch if !b => {
                        res = false;
                        break;
                    }
                    PureJdkOp::IntStreamNoneMatch if b => {
                        res = false;
                        break;
                    }
                    _ => {}
                }
            }
            push!(WideValue::Int(i32::from(res)));
        }
        PureJdkOp::IntStreamForEach => {
            let consumer = pop!();
            let sh = pop_ref_handle!("IntStream.forEach on null");
            let items = take_int_stream_items(sh, arena)?;
            for x in items {
                invoke_arena_lambda(
                    &consumer,
                    None,
                    &[WideValue::Int(x)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?;
            }
        }
        PureJdkOp::CollectorsToList => {
            let h = arena.alloc_collector(StreamCollectorKind::ToList)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectorsToUnmodifiableList => {
            let h = arena.alloc_collector(StreamCollectorKind::ToUnmodifiableList)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectorsToSet => {
            let h = arena.alloc_collector(StreamCollectorKind::ToSet)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectorsToUnmodifiableSet => {
            let h = arena.alloc_collector(StreamCollectorKind::ToUnmodifiableSet)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectorsJoining0 => {
            let h = arena.alloc_collector(StreamCollectorKind::Joining {
                delimiter: String::new(),
                prefix: String::new(),
                suffix: String::new(),
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectorsJoining1 => {
            let delim = extract_char_sequence(&pop!(), arena)?;
            let h = arena.alloc_collector(StreamCollectorKind::Joining {
                delimiter: delim,
                prefix: String::new(),
                suffix: String::new(),
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectorsJoining3 => {
            let suffix = extract_char_sequence(&pop!(), arena)?;
            let prefix = extract_char_sequence(&pop!(), arena)?;
            let delimiter = extract_char_sequence(&pop!(), arena)?;
            let h = arena.alloc_collector(StreamCollectorKind::Joining {
                delimiter,
                prefix,
                suffix,
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectorsToMap2 => {
            let val_fn = pop!();
            let key_fn = pop!();
            let h = arena.alloc_collector(StreamCollectorKind::ToMap {
                key_fn,
                val_fn,
                merge_fn: None,
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectorsToMap3 => {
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
        PureJdkOp::CollectorsCounting => {
            let h = arena.alloc_collector(StreamCollectorKind::Counting)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::ComparatorNaturalOrder => {
            let h = arena.alloc_comparator(ArenaComparatorKind::Natural)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::ComparatorReverseOrder => {
            let h = arena.alloc_comparator(ArenaComparatorKind::Reverse)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::ComparatorComparing => {
            let key_fn = pop!();
            let h = arena.alloc_comparator(ArenaComparatorKind::KeyExtractor {
                key_fn,
                reversed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::ComparatorComparingInt => {
            let key_fn = pop!();
            let h = arena.alloc_comparator(ArenaComparatorKind::IntKeyExtractor {
                key_fn,
                reversed: false,
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::ComparatorReversed => {
            let ch = pop_ref_handle!("Comparator.reversed on null");
            let new_kind = match arena.get(ch) {
                Some(ArenaPayload::Comparator { kind }) => match kind.clone() {
                    ArenaComparatorKind::Natural => ArenaComparatorKind::Reverse,
                    ArenaComparatorKind::Reverse => ArenaComparatorKind::Natural,
                    ArenaComparatorKind::KeyExtractor { key_fn, reversed } => {
                        ArenaComparatorKind::KeyExtractor {
                            key_fn,
                            reversed: !reversed,
                        }
                    }
                    ArenaComparatorKind::IntKeyExtractor { key_fn, reversed } => {
                        ArenaComparatorKind::IntKeyExtractor {
                            key_fn,
                            reversed: !reversed,
                        }
                    }
                },
                _ => return Err(VmError::TypeMismatch("Comparator.reversed requires arena Comparator")),
            };
            let h = arena.alloc_comparator(new_kind)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::OptionalMap => {
            let func = pop!();
            let oh = pop_ref_handle!("Optional.map on null");
            let inner = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Optional.map requires Optional")),
            };
            let out = match inner {
                None => None,
                Some(v) => {
                    let mapped = invoke_arena_lambda(
                        &func,
                        None,
                        &[v],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?
                    .ok_or(VmError::TypeMismatch("Optional.map returned void"))?;
                    if matches!(mapped, WideValue::Ref(0)) {
                        None
                    } else {
                        Some(mapped)
                    }
                }
            };
            let h = arena.alloc_optional(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::OptionalFilter => {
            let pred = pop!();
            let oh = pop_ref_handle!("Optional.filter on null");
            let inner = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Optional.filter requires Optional")),
            };
            let out = match inner {
                None => None,
                Some(v) => match invoke_arena_lambda(
                    &pred,
                    None,
                    std::slice::from_ref(&v),
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )? {
                    Some(WideValue::Int(b)) if b != 0 => Some(v),
                    Some(WideValue::Int(_)) => None,
                    _ => return Err(VmError::TypeMismatch("Optional.filter non-boolean")),
                },
            };
            let h = arena.alloc_optional(out)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::OptionalFlatMap => {
            let func = pop!();
            let oh = pop_ref_handle!("Optional.flatMap on null");
            let inner = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Optional.flatMap requires Optional")),
            };
            match inner {
                None => {
                    let h = arena.alloc_optional(None)?;
                    push!(WideValue::Ref(h));
                }
                Some(v) => {
                    let res = invoke_arena_lambda(
                        &func,
                        None,
                        &[v],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?
                    .ok_or(VmError::TypeMismatch("Optional.flatMap returned void"))?;
                    push!(res);
                }
            }
        }
        PureJdkOp::OptionalIfPresent => {
            let consumer = pop!();
            let oh = pop_ref_handle!("Optional.ifPresent on null");
            let inner = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Optional.ifPresent requires Optional")),
            };
            if let Some(v) = inner {
                invoke_arena_lambda(&consumer, None, &[v], caller, host, fuel, executed, arena, depth)?;
            }
        }
        PureJdkOp::OptionalIfPresentOrElse => {
            let runnable = pop!();
            let consumer = pop!();
            let oh = pop_ref_handle!("Optional.ifPresentOrElse on null");
            let inner = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Optional.ifPresentOrElse requires Optional")),
            };
            if let Some(v) = inner {
                invoke_arena_lambda(&consumer, None, &[v], caller, host, fuel, executed, arena, depth)?;
            } else {
                invoke_arena_lambda(&runnable, None, &[], caller, host, fuel, executed, arena, depth)?;
            }
        }
        PureJdkOp::OptionalOrElseGet => {
            let supplier = pop!();
            let oh = pop_ref_handle!("Optional.orElseGet on null");
            let inner = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Optional.orElseGet requires Optional")),
            };
            let res = match inner {
                Some(v) => v,
                None => invoke_arena_lambda(&supplier, None, &[], caller, host, fuel, executed, arena, depth)?
                    .ok_or(VmError::TypeMismatch("Optional.orElseGet supplier returned void"))?,
            };
            push!(res);
        }
        PureJdkOp::OptionalOrElseThrow0 => {
            let oh = pop_ref_handle!("Optional.orElseThrow on null");
            let inner = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Optional.orElseThrow requires Optional")),
            };
            match inner {
                Some(v) => push!(v),
                None => {
                    return Err(VmError::UncaughtException {
                        class: "java/util/NoSuchElementException".to_string(),
                        message: Some("No value present".to_string()),
                    })
                }
            }
        }
        PureJdkOp::OptionalOrElseThrow1 => {
            let supplier = pop!();
            let oh = pop_ref_handle!("Optional.orElseThrow(Supplier) on null");
            let inner = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Optional.orElseThrow requires Optional")),
            };
            match inner {
                Some(v) => push!(v),
                None => {
                    let ex = invoke_arena_lambda(&supplier, None, &[], caller, host, fuel, executed, arena, depth)?
                        .ok_or(VmError::TypeMismatch("Optional.orElseThrow supplier returned void"))?;
                    let cls = resolve_runtime_class(&ex, arena, host)
                        .map(Cow::into_owned)
                        .unwrap_or_else(|| "java/lang/RuntimeException".to_string());
                    return Err(VmError::UncaughtException {
                        class: cls,
                        message: extract_throwable_message(&ex, arena),
                    });
                }
            }
        }
        PureJdkOp::OptionalStream => {
            let oh = pop_ref_handle!("Optional.stream on null");
            let inner = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Optional.stream requires Optional")),
            };
            let h = arena.alloc_stream(inner.into_iter().collect())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::IterableForEach => {
            let consumer = pop!();
            let col = pop!();
            let items = extract_collection_items(&col, arena)?;
            for item in items {
                invoke_arena_lambda(&consumer, None, &[item], caller, host, fuel, executed, arena, depth)?;
            }
        }
        PureJdkOp::CollectionRemoveIf => {
            let pred = pop!();
            let ch = pop_ref_handle!("Collection.removeIf on null");
            let items = extract_collection_items(&WideValue::Ref(ch), arena)?;
            let mut kept = Vec::with_capacity(items.len());
            let mut removed = false;
            for item in items {
                match invoke_arena_lambda(
                    &pred,
                    None,
                    std::slice::from_ref(&item),
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )? {
                    Some(WideValue::Int(b)) if b != 0 => removed = true,
                    Some(WideValue::Int(_)) => kept.push(item),
                    _ => return Err(VmError::TypeMismatch("Collection.removeIf non-boolean")),
                }
            }
            match arena.get_mut(ch) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    *items = kept;
                }
                _ => return Err(VmError::TypeMismatch("Collection.removeIf requires Collection")),
            }
            push!(WideValue::Int(i32::from(removed)));
        }
        PureJdkOp::ListSort => {
            let cmp = pop!();
            let lh = pop_ref_handle!("List.sort on null");
            let mut items = match arena.get(lh) {
                Some(ArenaPayload::List { items, .. }) => items.clone(),
                _ => return Err(VmError::TypeMismatch("List.sort requires hook-local List")),
            };
            let cmp_opt = if matches!(cmp, WideValue::Ref(0)) {
                None
            } else {
                Some(&cmp)
            };
            for i in 1..items.len() {
                let mut j = i;
                while j > 0 {
                    let ord = compare_wide_values(
                        &items[j - 1],
                        &items[j],
                        cmp_opt,
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?;
                    if ord == std::cmp::Ordering::Greater {
                        items.swap(j - 1, j);
                        j -= 1;
                    } else {
                        break;
                    }
                }
            }
            if let Some(ArenaPayload::List { items: dst, .. }) = arena.get_mut(lh) {
                *dst = items;
            }
        }
        PureJdkOp::MapForEach => {
            let consumer = pop!();
            let m = pop!();
            let entries = extract_map_entries(&m, arena)?;
            for (k, v) in entries {
                invoke_arena_lambda(&consumer, None, &[k, v], caller, host, fuel, executed, arena, depth)?;
            }
        }
        PureJdkOp::MapComputeIfAbsent => {
            let func = pop!();
            let key = pop!();
            let mh = pop_ref_handle!("Map.computeIfAbsent on null");
            let existing = match arena.get(mh) {
                Some(ArenaPayload::Map { entries, .. }) => entries
                    .iter()
                    .find(|(k, _)| wide_values_equal(k, &key, arena))
                    .map(|(_, v)| v.clone())
                    .filter(|v| !matches!(v, WideValue::Ref(0))),
                _ => return Err(VmError::TypeMismatch("Map.computeIfAbsent requires Map")),
            };
            let result = if let Some(val) = existing {
                val
            } else {
                let computed = invoke_arena_lambda(
                    &func,
                    None,
                    std::slice::from_ref(&key),
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?
                .ok_or(VmError::TypeMismatch("Map.computeIfAbsent returned void"))?;
                if !matches!(computed, WideValue::Ref(0)) {
                    let entries_snapshot = extract_map_entries(&WideValue::Ref(mh), arena)?;
                    let pos = entries_snapshot
                        .iter()
                        .position(|(k, _)| wide_values_equal(k, &key, arena));
                    match arena.get_mut(mh) {
                        Some(ArenaPayload::Map { entries, .. }) => {
                            if let Some(idx) = pos {
                                entries[idx].1 = computed.clone();
                            } else {
                                if entries.len() >= MAX_ARENA_ARRAY_LEN {
                                    return Err(VmError::ArenaExhausted("arena map entry cap"));
                                }
                                entries.push((key, computed.clone()));
                            }
                        }
                        _ => return Err(VmError::TypeMismatch("Map.computeIfAbsent requires Map")),
                    }
                }
                computed
            };
            push!(result);
        }
        PureJdkOp::MapMerge => {
            let remapping = pop!();
            let new_val = pop!();
            let key = pop!();
            let mh = pop_ref_handle!("Map.merge on null");
            let entries_snapshot = extract_map_entries(&WideValue::Ref(mh), arena)?;
            let found = entries_snapshot
                .iter()
                .enumerate()
                .find(|(_, (k, _))| wide_values_equal(k, &key, arena))
                .map(|(i, (_, v))| (i, v.clone()));
            let final_val = match found {
                Some((idx, old_v)) if !matches!(old_v, WideValue::Ref(0)) => {
                    let merged = invoke_arena_lambda(
                        &remapping,
                        None,
                        &[old_v, new_val],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?
                    .ok_or(VmError::TypeMismatch("Map.merge returned void"))?;
                    if let Some(ArenaPayload::Map { entries, .. }) = arena.get_mut(mh) {
                        if matches!(merged, WideValue::Ref(0)) {
                            entries.remove(idx);
                        } else {
                            entries[idx].1 = merged.clone();
                        }
                    }
                    merged
                }
                Some((idx, _)) => {
                    if let Some(ArenaPayload::Map { entries, .. }) = arena.get_mut(mh) {
                        entries[idx].1 = new_val.clone();
                    }
                    new_val
                }
                None => {
                    if let Some(ArenaPayload::Map { entries, .. }) = arena.get_mut(mh) {
                        if entries.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("arena map entry cap"));
                        }
                        entries.push((key, new_val.clone()));
                    }
                    new_val
                }
            };
            push!(final_val);
        }
        // --- Bounded hook-local pure Logger sink ---
        PureJdkOp::Slf4jGetLogger => {
            let name = wide_value_to_display(&pop!(), arena);
            let h = arena.alloc_logger("org/slf4j/Logger", name)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::Log4jGetLogger0 => {
            let h = arena.alloc_logger("org/apache/logging/log4j/Logger", caller.class_name.clone())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::Log4jGetLogger1 => {
            let name = wide_value_to_display(&pop!(), arena);
            let h = arena.alloc_logger("org/apache/logging/log4j/Logger", name)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::LogUtilsGetLogger => {
            let h = arena.alloc_logger("org/slf4j/Logger", caller.class_name.clone())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::LoggerLog1 => {
            let msg = pop!();
            let _logger = pop!();
            let text = wide_value_to_display(&msg, arena);
            arena.record_log(text);
        }
        PureJdkOp::LoggerLog2 => {
            let arg1 = pop!();
            let msg = pop!();
            let _logger = pop!();
            let template = wide_value_to_display(&msg, arena);
            let rendered = match &arg1 {
                WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
                    Some(ArenaPayload::Array { elements, .. }) => {
                        format_slf4j_message(&template, elements, arena)
                    }
                    _ => format_slf4j_message(&template, &[arg1], arena),
                },
                _ => format_slf4j_message(&template, &[arg1], arena),
            };
            arena.record_log(rendered);
        }
        PureJdkOp::LoggerLog3 => {
            let arg2 = pop!();
            let arg1 = pop!();
            let msg = pop!();
            let _logger = pop!();
            let template = wide_value_to_display(&msg, arena);
            let rendered = format_slf4j_message(&template, &[arg1, arg2], arena);
            arena.record_log(rendered);
        }
        PureJdkOp::LoggerIsEnabled(enabled) => {
            let _logger = pop!();
            push!(WideValue::Int(i32::from(enabled)));
        }
        // --- Bounded hook-local Mixin CallbackInfo / CallbackInfoReturnable ---
        PureJdkOp::CallbackInfoCancel => {
            let ch = pop_ref_handle!("CallbackInfo.cancel on null");
            match arena.get_mut(ch) {
                Some(ArenaPayload::CallbackInfo {
                    cancellable,
                    cancelled,
                    ..
                }) => {
                    if !*cancellable {
                        return Err(VmError::TypeMismatch(
                            "CallbackInfo.cancel on non-cancellable callback",
                        ));
                    }
                    *cancelled = true;
                }
                _ => return Err(VmError::TypeMismatch("CallbackInfo.cancel requires CallbackInfo")),
            }
        }
        PureJdkOp::CallbackInfoIsCancelled => {
            let ch = pop_ref_handle!("CallbackInfo.isCancelled on null");
            let flag = match arena.get(ch) {
                Some(ArenaPayload::CallbackInfo { cancelled, .. }) => *cancelled,
                _ => return Err(VmError::TypeMismatch("CallbackInfo.isCancelled requires CallbackInfo")),
            };
            push!(WideValue::Int(i32::from(flag)));
        }
        PureJdkOp::CallbackInfoIsCancellable => {
            let ch = pop_ref_handle!("CallbackInfo.isCancellable on null");
            let flag = match arena.get(ch) {
                Some(ArenaPayload::CallbackInfo { cancellable, .. }) => *cancellable,
                _ => {
                    return Err(VmError::TypeMismatch(
                        "CallbackInfo.isCancellable requires CallbackInfo",
                    ))
                }
            };
            push!(WideValue::Int(i32::from(flag)));
        }
        PureJdkOp::CallbackInfoGetId => {
            let ch = pop_ref_handle!("CallbackInfo.getId on null");
            let id = match arena.get(ch) {
                Some(ArenaPayload::CallbackInfo { id, .. }) => id.clone(),
                _ => return Err(VmError::TypeMismatch("CallbackInfo.getId requires CallbackInfo")),
            };
            push_str_bounded!(id);
        }
        PureJdkOp::CallbackInfoSetReturnValue => {
            let ret = pop!();
            let ch = pop_ref_handle!("CallbackInfoReturnable.setReturnValue on null");
            match arena.get_mut(ch) {
                Some(ArenaPayload::CallbackInfo {
                    class,
                    cancellable,
                    cancelled,
                    has_return_value,
                    return_value,
                    ..
                }) if *class
                    == "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable" =>
                {
                    if !*cancellable {
                        return Err(VmError::TypeMismatch(
                            "CallbackInfoReturnable.setReturnValue on non-cancellable callback",
                        ));
                    }
                    *cancelled = true;
                    *has_return_value = true;
                    *return_value = Some(ret);
                }
                _ => {
                    return Err(VmError::TypeMismatch(
                        "setReturnValue requires CallbackInfoReturnable",
                    ))
                }
            }
        }
        PureJdkOp::CallbackInfoGetReturnValue => {
            let ch = pop_ref_handle!("CallbackInfoReturnable.getReturnValue on null");
            let ret = match arena.get(ch) {
                Some(ArenaPayload::CallbackInfo { return_value, .. }) => {
                    return_value.clone().unwrap_or(WideValue::Ref(0))
                }
                _ => return Err(VmError::TypeMismatch("getReturnValue requires CallbackInfoReturnable")),
            };
            push!(ret);
        }
        PureJdkOp::CallbackInfoGetReturnValueBool => {
            let ch = pop_ref_handle!("getReturnValueZ on null");
            let b = match arena.get(ch) {
                Some(ArenaPayload::CallbackInfo {
                    return_value: Some(v),
                    ..
                }) => wide_value_as_bool(v, arena),
                Some(ArenaPayload::CallbackInfo { return_value: None, .. }) => false,
                _ => return Err(VmError::TypeMismatch("getReturnValueZ requires CallbackInfoReturnable")),
            };
            push!(WideValue::Int(i32::from(b)));
        }
        PureJdkOp::CallbackInfoGetReturnValueInt => {
            let ch = pop_ref_handle!("getReturnValueI on null");
            let i = match arena.get(ch) {
                Some(ArenaPayload::CallbackInfo {
                    return_value: Some(v),
                    ..
                }) => wide_value_as_i64(v, arena).unwrap_or(0) as i32,
                Some(ArenaPayload::CallbackInfo { return_value: None, .. }) => 0,
                _ => return Err(VmError::TypeMismatch("getReturnValueI requires CallbackInfoReturnable")),
            };
            push!(WideValue::Int(i));
        }
        PureJdkOp::CallbackInfoGetReturnValueLong => {
            let ch = pop_ref_handle!("getReturnValueJ on null");
            let l = match arena.get(ch) {
                Some(ArenaPayload::CallbackInfo {
                    return_value: Some(v),
                    ..
                }) => wide_value_as_i64(v, arena).unwrap_or(0),
                Some(ArenaPayload::CallbackInfo { return_value: None, .. }) => 0,
                _ => return Err(VmError::TypeMismatch("getReturnValueJ requires CallbackInfoReturnable")),
            };
            push!(WideValue::Long(l));
        }
        PureJdkOp::CallbackInfoGetReturnValueFloat => {
            let ch = pop_ref_handle!("getReturnValueF on null");
            let f = match arena.get(ch) {
                Some(ArenaPayload::CallbackInfo {
                    return_value: Some(v),
                    ..
                }) => wide_value_as_f64(v, arena).unwrap_or(0.0) as f32,
                Some(ArenaPayload::CallbackInfo { return_value: None, .. }) => 0.0,
                _ => return Err(VmError::TypeMismatch("getReturnValueF requires CallbackInfoReturnable")),
            };
            push!(WideValue::Float(f));
        }
        PureJdkOp::CallbackInfoGetReturnValueDouble => {
            let ch = pop_ref_handle!("getReturnValueD on null");
            let d = match arena.get(ch) {
                Some(ArenaPayload::CallbackInfo {
                    return_value: Some(v),
                    ..
                }) => wide_value_as_f64(v, arena).unwrap_or(0.0),
                Some(ArenaPayload::CallbackInfo { return_value: None, .. }) => 0.0,
                _ => return Err(VmError::TypeMismatch("getReturnValueD requires CallbackInfoReturnable")),
            };
            push!(WideValue::Double(d));
        }
        _ => {
            return super::execute_pure_jdk_op_datafixer::execute_pure_jdk_op_datafixer(
                op, stack, slots, max_stack, caller, host, fuel, executed, arena, depth,
            );
        }
    }
    Ok(())
}
