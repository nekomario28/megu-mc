// SPDX-License-Identifier: LGPL-3.0-or-later
#![allow(unused_macros)]
//! Runtime-standard opcode execution, part 5: the Wave 6 read-only SecureJar/URL/metadata
//! intrinsics and the Wave 7 Kotlin/Gson/Map tails, ending in the unknown-op failure.

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_runtime_std_op_wave6(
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
        // --- Wave 6: Read-only SecureJar metadata, URLDecoder/URLEncoder, Iterator/IntStream,
        // Duration.parse, Observable, Properties.load, Fabric TriState ---
        RuntimeStdOp::SecureJarOp(which) => match which {
            0 => {
                let _sj = pop!();
                let h = arena.alloc_const_token(
                    "cpw/mods/jarhandling/SecureJar$ModuleDataProvider",
                    "megu-closed-jar",
                )?;
                push!(WideValue::Ref(h));
            }
            1 | 4 => {
                let _recv = pop!();
                push!(WideValue::Str("megu-closed-jar".to_string()));
            }
            2 => {
                let _sj = pop!();
                let sh = arena.alloc(ArenaPayload::Set {
                    class: "java/util/HashSet",
                    items: Vec::new(),
                })?;
                push!(WideValue::Ref(sh));
            }
            3 => {
                let _sj = pop!();
                push!(WideValue::Int(0));
            }
            5 => {
                let _mdp = pop!();
                let uh = arena.alloc(ArenaPayload::UriValue {
                    raw: "jar:file:///megu-closed-jar!/".to_string(),
                })?;
                push!(WideValue::Ref(uh));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::UrlCodecOp(which) => {
            let _charset = pop!();
            let input = wide_value_to_string(&pop!(), arena);
            let out = if which == 0 {
                // RFC 3986 / application/x-www-form-urlencoded percent-decoding
                let bytes = input.as_bytes();
                let mut decoded: Vec<u8> = Vec::with_capacity(bytes.len());
                let mut i = 0;
                while i < bytes.len() {
                    if bytes[i] == b'+' {
                        decoded.push(b' ');
                        i += 1;
                    } else if bytes[i] == b'%' && i + 2 < bytes.len() {
                        let hi = (bytes[i + 1] as char).to_digit(16);
                        let lo = (bytes[i + 2] as char).to_digit(16);
                        if let (Some(h), Some(l)) = (hi, lo) {
                            decoded.push(((h << 4) | l) as u8);
                            i += 3;
                        } else {
                            decoded.push(bytes[i]);
                            i += 1;
                        }
                    } else {
                        decoded.push(bytes[i]);
                        i += 1;
                    }
                }
                String::from_utf8_lossy(&decoded).into_owned()
            } else {
                // application/x-www-form-urlencoded percent-encoding
                let mut encoded = String::with_capacity(input.len());
                for &b in input.as_bytes() {
                    if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'*') {
                        encoded.push(b as char);
                    } else if b == b' ' {
                        encoded.push('+');
                    } else {
                        use std::fmt::Write;
                        let _ = write!(encoded, "%{b:02X}");
                    }
                    if encoded.len() > MAX_STRING_LEN {
                        return Err(VmError::StringTooLong {
                            len: encoded.len(),
                            max: MAX_STRING_LEN,
                        });
                    }
                }
                encoded
            };
            push!(WideValue::Str(out));
        }
        RuntimeStdOp::Wave6StreamIterOp(which) => match which {
            0 => {
                // Stream.close() / BaseStream.close() — deterministic no-op on hook-local stream
                let _s = pop!();
            }
            1 => {
                let action = pop!();
                let ih = pop_ref_handle!("Iterator.forEachRemaining on null");
                let remaining: Vec<WideValue> = match arena.get_mut(ih) {
                    Some(ArenaPayload::Iterator { items, index, .. }) => {
                        let start = (*index).min(items.len());
                        *index = items.len();
                        items[start..].to_vec()
                    }
                    _ => Vec::new(),
                };
                for item in remaining {
                    invoke_arena_lambda(
                        &action,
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
            2 => {
                let sh = pop_ref_handle!("IntStream.distinct on null");
                let items = take_int_stream_items(sh, arena)?;
                let mut uniq = Vec::with_capacity(items.len());
                for x in items {
                    if !uniq.contains(&x) {
                        uniq.push(x);
                    }
                }
                let nh = arena.alloc_int_stream(uniq)?;
                push!(WideValue::Ref(nh));
            }
            3 => {
                let op_lam = pop!();
                let sh = pop_ref_handle!("IntStream.reduce on null");
                let items = take_int_stream_items(sh, arena)?;
                let mut acc: Option<i32> = None;
                for x in items {
                    acc = match acc {
                        None => Some(x),
                        Some(prev) => {
                            let res = invoke_arena_lambda(
                                &op_lam,
                                None,
                                &[WideValue::Int(prev), WideValue::Int(x)],
                                caller,
                                host,
                                fuel,
                                executed,
                                arena,
                                depth,
                            )?;
                            Some(match res {
                                Some(WideValue::Int(v)) => v,
                                _ => prev,
                            })
                        }
                    };
                }
                let oh = arena.alloc(ArenaPayload::Optional {
                    value: acc.map(WideValue::Int),
                })?;
                push!(WideValue::Ref(oh));
            }
            4 => {
                let op_lam = pop!();
                let mut acc = pop_int!();
                let sh = pop_ref_handle!("IntStream.reduce(identity, op) on null");
                let items = take_int_stream_items(sh, arena)?;
                for x in items {
                    let res = invoke_arena_lambda(
                        &op_lam,
                        None,
                        &[WideValue::Int(acc), WideValue::Int(x)],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?;
                    if let Some(WideValue::Int(v)) = res {
                        acc = v;
                    }
                }
                push!(WideValue::Int(acc));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::DurationParse => {
            let raw = wide_value_to_string(&pop!(), arena);
            let s = raw.trim();
            let neg = s.starts_with('-');
            let body = s.trim_start_matches(['-', '+']);
            let mut total_secs: i64 = 0;
            let mut num: i64 = 0;
            let mut in_time = false;
            if let Some(rest) = body.strip_prefix('P') {
                for ch in rest.chars() {
                    match ch {
                        'T' => in_time = true,
                        '0'..='9' => {
                            num = num.saturating_mul(10).saturating_add(i64::from(ch as u8 - b'0'));
                        }
                        'D' if !in_time => {
                            total_secs = total_secs.saturating_add(num.saturating_mul(86_400));
                            num = 0;
                        }
                        'H' if in_time => {
                            total_secs = total_secs.saturating_add(num.saturating_mul(3_600));
                            num = 0;
                        }
                        'M' if in_time => {
                            total_secs = total_secs.saturating_add(num.saturating_mul(60));
                            num = 0;
                        }
                        'S' if in_time => {
                            total_secs = total_secs.saturating_add(num);
                            num = 0;
                        }
                        _ => num = 0,
                    }
                }
            }
            if neg {
                total_secs = total_secs.saturating_neg();
            }
            let dh = arena.alloc(ArenaPayload::Duration {
                nanos: i128::from(total_secs) * 1_000_000_000,
            })?;
            push!(WideValue::Ref(dh));
        }
        RuntimeStdOp::ObservableOp(which) => match which {
            0 | 3 => {
                let _arg = pop!();
                let _obs = pop!();
            }
            1 => {
                let _obs = pop!();
            }
            2 => {
                let _obs = pop!();
                push!(WideValue::Int(0));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::PropertiesLoad => {
            let src_h = pop_ref_handle!("Properties.load null stream/reader");
            let prop_h = pop_ref_handle!("Properties.load on null Properties");
            let text = match arena.get(src_h) {
                Some(ArenaPayload::ByteBuf {
                    bytes, reader_idx, ..
                }) => {
                    let slice = &bytes[(*reader_idx).min(bytes.len())..];
                    String::from_utf8_lossy(slice).into_owned()
                }
                Some(ArenaPayload::StringBuilder { buf }) => buf.clone(),
                _ => String::new(),
            };
            let mut parsed: Vec<(WideValue, WideValue)> = Vec::new();
            for line in text.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
                    continue;
                }
                if let Some((k, v)) = trimmed.split_once('=').or_else(|| trimmed.split_once(':')) {
                    parsed.push((
                        WideValue::Str(k.trim().to_string()),
                        WideValue::Str(v.trim().to_string()),
                    ));
                }
            }
            if let Some(ArenaPayload::Map { entries, .. }) = arena.get_mut(prop_h) {
                for (k, v) in parsed {
                    if let Some(slot) = entries.iter_mut().find(|(ek, _)| ek == &k) {
                        slot.1 = v;
                    } else if entries.len() < MAX_ARENA_ARRAY_LEN {
                        entries.push((k, v));
                    } else {
                        return Err(VmError::ArenaExhausted("Properties.load entry limit"));
                    }
                }
            }
        }
        RuntimeStdOp::TriStateOp(which) => match which {
            0 => {
                let v = pop!();
                let tag = match v {
                    WideValue::Int(i) => if i != 0 { "TRUE" } else { "FALSE" },
                    WideValue::Ref(0) => "DEFAULT",
                    WideValue::Ref(h) => match arena.get(h) {
                        Some(ArenaPayload::Boxed { value, .. }) => match value {
                            WideValue::Int(i) if *i != 0 => "TRUE",
                            _ => "FALSE",
                        },
                        _ => "DEFAULT",
                    },
                    _ => "DEFAULT",
                };
                let h = arena.alloc_const_token("net/fabricmc/fabric/api/util/TriState", tag)?;
                push!(WideValue::Ref(h));
            }
            1 => {
                let h = pop_ref_handle!("TriState.get on null");
                let b = matches!(
                    arena.get(h),
                    Some(ArenaPayload::ConstToken { tag: "TRUE", .. })
                );
                push!(WideValue::Int(i32::from(b)));
            }
            2 => {
                let fallback = pop_int!();
                let h = pop_ref_handle!("TriState.orElse on null");
                let res = match arena.get(h) {
                    Some(ArenaPayload::ConstToken { tag: "TRUE", .. }) => 1,
                    Some(ArenaPayload::ConstToken { tag: "FALSE", .. }) => 0,
                    _ => i32::from(fallback != 0),
                };
                push!(WideValue::Int(res));
            }
            3 => {
                let sup = pop!();
                let h = pop_ref_handle!("TriState.orElseGet on null");
                let res = match arena.get(h) {
                    Some(ArenaPayload::ConstToken { tag: "TRUE", .. }) => 1,
                    Some(ArenaPayload::ConstToken { tag: "FALSE", .. }) => 0,
                    _ => match invoke_arena_lambda(
                        &sup,
                        None,
                        &[],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )? {
                        Some(WideValue::Int(i)) => i32::from(i != 0),
                        _ => 0,
                    },
                };
                push!(WideValue::Int(res));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        // --- Wave 7: Kotlin JDK7+ addSuppressed, Gson TypeToken, Map.compute,
        // ServiceLoader.forEach, LocalDate.getDayOfWeek ---
        RuntimeStdOp::KotlinAddSuppressed(which) => {
            let _suppressed = pop!();
            let _cause = pop!();
            if which == 0 {
                let _impl_recv = pop!();
            }
        }
        RuntimeStdOp::TypeTokenOp(which) => match which {
            0 => {
                let arg = pop!();
                let cls = match arg {
                    WideValue::Ref(h) => match arena.get(h) {
                        Some(ArenaPayload::ClassToken { class }) => class.clone(),
                        _ => "java/lang/Object".to_string(),
                    },
                    _ => "java/lang/Object".to_string(),
                };
                let h = arena.alloc(ArenaPayload::Object {
                    class: "com/google/gson/reflect/TypeToken".to_string(),
                    descriptor: None,
                    args: vec![WideValue::Str(cls)],
                })?;
                push!(WideValue::Ref(h));
            }
            1 | 2 => {
                let h = pop_ref_handle!("TypeToken getter on null");
                let raw = match arena.get(h) {
                    Some(ArenaPayload::Object { args, .. }) => match args.first() {
                        Some(WideValue::Str(s)) => s.clone(),
                        _ => "java/lang/Object".to_string(),
                    },
                    _ => "java/lang/Object".to_string(),
                };
                let th = arena.intern_class_token(&raw)?;
                push!(WideValue::Ref(th));
            }
            3 => {
                let _type_args = pop!();
                let raw_arg = pop!();
                let cls = match raw_arg {
                    WideValue::Ref(h) => match arena.get(h) {
                        Some(ArenaPayload::ClassToken { class }) => class.clone(),
                        _ => "java/lang/Object".to_string(),
                    },
                    _ => "java/lang/Object".to_string(),
                };
                let h = arena.alloc(ArenaPayload::Object {
                    class: "com/google/gson/reflect/TypeToken".to_string(),
                    descriptor: None,
                    args: vec![WideValue::Str(cls)],
                })?;
                push!(WideValue::Ref(h));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::MapCompute => {
            let remapping = pop!();
            let key = pop!();
            let mh = pop_ref_handle!("Map.compute on null");
            let old_val = match arena.get(mh) {
                Some(ArenaPayload::Map { entries, .. }) => entries
                    .iter()
                    .find(|(k, _)| k == &key)
                    .map(|(_, v)| v.clone())
                    .unwrap_or(WideValue::Ref(0)),
                _ => return Err(VmError::TypeMismatch("Map.compute expected Map")),
            };
            let computed = invoke_arena_lambda(
                &remapping,
                None,
                &[key.clone(), old_val],
                caller,
                host,
                fuel,
                executed,
                arena,
                depth,
            )?
            .unwrap_or(WideValue::Ref(0));
            if let Some(ArenaPayload::Map { entries, .. }) = arena.get_mut(mh) {
                if matches!(computed, WideValue::Ref(0)) {
                    entries.retain(|(k, _)| k != &key);
                } else if let Some(slot) = entries.iter_mut().find(|(k, _)| k == &key) {
                    slot.1 = computed.clone();
                } else if entries.len() < MAX_ARENA_ARRAY_LEN {
                    entries.push((key, computed.clone()));
                } else {
                    return Err(VmError::ArenaExhausted("Map.compute entry limit"));
                }
            }
            push!(computed);
        }
        RuntimeStdOp::ServiceLoaderForEach => {
            let action = pop!();
            let lh = pop_ref_handle!("ServiceLoader.forEach on null");
            let items: Vec<WideValue> = match arena.get(lh) {
                Some(ArenaPayload::ServiceLoader { instances, .. }) => {
                    instances.iter().copied().map(WideValue::Ref).collect()
                }
                Some(ArenaPayload::List { items, .. }) => items.clone(),
                _ => Vec::new(),
            };
            for item in items {
                invoke_arena_lambda(
                    &action,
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
        RuntimeStdOp::LocalDateDayOfWeek => {
            let dh = pop_ref_handle!("LocalDate.getDayOfWeek on null");
            let secs = match arena.get(dh) {
                Some(ArenaPayload::DateVal { millis }) => *millis / 1000,
                _ => 0,
            };
            // 1970-01-01 was Thursday (index 3 in MON..SUN)
            let days = secs.div_euclid(86_400);
            let dow = match (days + 3).rem_euclid(7) {
                0 => "MONDAY",
                1 => "TUESDAY",
                2 => "WEDNESDAY",
                3 => "THURSDAY",
                4 => "FRIDAY",
                5 => "SATURDAY",
                _ => "SUNDAY",
            };
            let h = arena.alloc_const_token("java/time/DayOfWeek", dow)?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::InvocationTargetGetTarget => {
            let h = pop_ref_handle!("InvocationTargetException.getTargetException on null");
            let cause = match arena.get(h) {
                Some(ArenaPayload::Object { args, .. }) => args
                    .iter()
                    .find(|v| matches!(v, WideValue::Ref(r) if *r != 0))
                    .cloned()
                    .unwrap_or(WideValue::Ref(0)),
                _ => WideValue::Ref(0),
            };
            push!(cause);
        }
        RuntimeStdOp::StreamMapMulti => {
            let mapper = pop!();
            let sh = pop_ref_handle!("Stream.mapMulti on null");
            let items = take_stream_items(sh, arena)?;
            let acc_list = arena.alloc_list("java/util/ArrayList", Vec::new())?;
            let consumer = arena.alloc_lambda(
                "java/util/function/Consumer".to_string(),
                "accept".to_string(),
                "__megu_builtin__".to_string(),
                "list_add".to_string(),
                "(Ljava/lang/Object;)V".to_string(),
                true,
                vec![WideValue::Ref(acc_list)],
            )?;
            for item in items {
                invoke_arena_lambda(
                    &mapper,
                    None,
                    &[item, WideValue::Ref(consumer)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?;
            }
            let out = match arena.get(acc_list) {
                Some(ArenaPayload::List { items, .. }) => items.clone(),
                _ => Vec::new(),
            };
            let out_sh = arena.alloc_stream(out)?;
            push!(WideValue::Ref(out_sh));
        }
        RuntimeStdOp::TemporalAmountOp(which) => match which {
            0 => {
                let _h = pop_ref_handle!("TemporalAmount.getUnits on null");
                let s_tok = arena.alloc_const_token("java/time/temporal/ChronoUnit", "SECONDS")?;
                let n_tok = arena.alloc_const_token("java/time/temporal/ChronoUnit", "NANOS")?;
                let lh = arena.alloc_list(
                    "java/util/ArrayList",
                    vec![WideValue::Ref(s_tok), WideValue::Ref(n_tok)],
                )?;
                push!(WideValue::Ref(lh));
            }
            _ => {
                let unit = pop!();
                let ah = pop_ref_handle!("TemporalAmount.get on null");
                let unit_tag = match unit {
                    WideValue::Ref(uh) => match arena.get(uh) {
                        Some(ArenaPayload::ConstToken { tag, .. }) => *tag,
                        _ => "",
                    },
                    _ => "",
                };
                let nanos = match arena.get(ah) {
                    Some(ArenaPayload::Duration { nanos }) => *nanos,
                    _ => 0,
                };
                let val: i64 = match unit_tag {
                    "SECONDS" => (nanos / 1_000_000_000) as i64,
                    "NANOS" => (nanos % 1_000_000_000) as i64,
                    "MILLIS" => (nanos / 1_000_000) as i64,
                    "MICROS" => (nanos / 1_000) as i64,
                    _ => return Err(VmError::TypeMismatch("unsupported TemporalUnit")),
                };
                push!(WideValue::Long(val));
            }
        },
        RuntimeStdOp::MonthChronoOp(which) => {
            const MONTHS: [&str; 12] = [
                "JANUARY", "FEBRUARY", "MARCH", "APRIL", "MAY", "JUNE",
                "JULY", "AUGUST", "SEPTEMBER", "OCTOBER", "NOVEMBER", "DECEMBER",
            ];
            const CHRONO: [&str; 16] = [
                "NANOS", "MICROS", "MILLIS", "SECONDS", "MINUTES", "HOURS", "HALF_DAYS", "DAYS",
                "WEEKS", "MONTHS", "YEARS", "DECADES", "CENTURIES", "MILLENNIA", "ERAS", "FOREVER",
            ];
            match which {
                0 | 12 => {
                    let h = pop_ref_handle!("Month.getValue/ordinal on null");
                    let idx = match arena.get(h) {
                        Some(ArenaPayload::ConstToken { tag, .. }) => {
                            MONTHS.iter().position(|m| m == tag).unwrap_or(0) as i32
                        }
                        _ => 0,
                    };
                    push!(WideValue::Int(if which == 0 { idx + 1 } else { idx }));
                }
                1 | 6 => {
                    let h = pop_ref_handle!("Month/ChronoUnit.name on null");
                    let s = match arena.get(h) {
                        Some(ArenaPayload::ConstToken { tag, .. }) => (*tag).to_string(),
                        _ => String::new(),
                    };
                    push!(WideValue::Str(s));
                }
                2 => {
                    let m = match pop!() {
                        WideValue::Int(i) => i,
                        _ => return Err(VmError::TypeMismatch("Month.of expected int")),
                    };
                    if !(1..=12).contains(&m) {
                        return Err(VmError::TypeMismatch("Month.of out of range 1..=12"));
                    }
                    let h = arena.alloc_const_token("java/time/Month", MONTHS[(m - 1) as usize])?;
                    push!(WideValue::Ref(h));
                }
                3 => {
                    let mut elems = Vec::with_capacity(12);
                    for tag in MONTHS {
                        elems.push(WideValue::Ref(
                            arena.alloc_const_token("java/time/Month", tag)?,
                        ));
                    }
                    let ah = arena.alloc(ArenaPayload::Array {
                        kind: ArrayKind::Ref,
                        element_class: Some("java/time/Month".to_string()),
                        elements: elems,
                    })?;
                    push!(WideValue::Ref(ah));
                }
                4 => {
                    let name = match pop!() {
                        WideValue::Str(s) => s,
                        _ => return Err(VmError::TypeMismatch("Month.valueOf expected String")),
                    };
                    let tag = MONTHS
                        .iter()
                        .copied()
                        .find(|m| *m == name.as_str())
                        .ok_or(VmError::TypeMismatch("Month.valueOf unknown constant"))?;
                    let h = arena.alloc_const_token("java/time/Month", tag)?;
                    push!(WideValue::Ref(h));
                }
                5 => {
                    let h = pop_ref_handle!("ChronoUnit.ordinal on null");
                    let idx = match arena.get(h) {
                        Some(ArenaPayload::ConstToken { tag, .. }) => {
                            CHRONO.iter().position(|c| c == tag).unwrap_or(0) as i32
                        }
                        _ => 0,
                    };
                    push!(WideValue::Int(idx));
                }
                7 => {
                    let h = pop_ref_handle!("ChronoUnit.getDuration on null");
                    let tag = match arena.get(h) {
                        Some(ArenaPayload::ConstToken { tag, .. }) => *tag,
                        _ => "SECONDS",
                    };
                    let nanos: i128 = match tag {
                        "NANOS" => 1,
                        "MICROS" => 1_000,
                        "MILLIS" => 1_000_000,
                        "SECONDS" => 1_000_000_000,
                        "MINUTES" => 60_000_000_000,
                        "HOURS" => 3_600_000_000_000,
                        "HALF_DAYS" => 43_200_000_000_000,
                        "DAYS" => 86_400_000_000_000,
                        "WEEKS" => 604_800_000_000_000,
                        "MONTHS" => 2_629_746_000_000_000,
                        "YEARS" => 31_556_952_000_000_000,
                        "DECADES" => 315_569_520_000_000_000,
                        "CENTURIES" => 3_155_695_200_000_000_000,
                        "MILLENNIA" => 31_556_952_000_000_000_000,
                        _ => i64::MAX as i128 * 1_000_000_000,
                    };
                    let dh = arena.alloc(ArenaPayload::Duration { nanos })?;
                    push!(WideValue::Ref(dh));
                }
                8 => {
                    let mut elems = Vec::with_capacity(16);
                    for tag in CHRONO {
                        elems.push(WideValue::Ref(
                            arena.alloc_const_token("java/time/temporal/ChronoUnit", tag)?,
                        ));
                    }
                    let ah = arena.alloc(ArenaPayload::Array {
                        kind: ArrayKind::Ref,
                        element_class: Some("java/time/temporal/ChronoUnit".to_string()),
                        elements: elems,
                    })?;
                    push!(WideValue::Ref(ah));
                }
                9 => {
                    let name = match pop!() {
                        WideValue::Str(s) => s,
                        _ => {
                            return Err(VmError::TypeMismatch(
                                "ChronoUnit.valueOf expected String",
                            ))
                        }
                    };
                    let tag = CHRONO
                        .iter()
                        .copied()
                        .find(|c| *c == name.as_str())
                        .ok_or(VmError::TypeMismatch("ChronoUnit.valueOf unknown constant"))?;
                    let h = arena.alloc_const_token("java/time/temporal/ChronoUnit", tag)?;
                    push!(WideValue::Ref(h));
                }
                10 | 11 => {
                    let h = pop_ref_handle!("ChronoUnit.isDateBased/isTimeBased on null");
                    let tag = match arena.get(h) {
                        Some(ArenaPayload::ConstToken { tag, .. }) => *tag,
                        _ => "",
                    };
                    let is_time = matches!(
                        tag,
                        "NANOS" | "MICROS" | "MILLIS" | "SECONDS" | "MINUTES" | "HOURS" | "HALF_DAYS"
                    );
                    let is_date = matches!(
                        tag,
                        "DAYS" | "WEEKS" | "MONTHS" | "YEARS" | "DECADES" | "CENTURIES" | "MILLENNIA" | "ERAS"
                    );
                    push!(WideValue::Int(i32::from(if which == 10 {
                        is_date
                    } else {
                        is_time
                    })));
                }
                _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
            }
        }
        RuntimeStdOp::PointOp(which) => match which {
            0 | 1 => {
                let h = pop_ref_handle!("Point.getX/getY on null");
                let key = if which == 0 { "x" } else { "y" };
                let coord = match arena.get(h) {
                    Some(ArenaPayload::PoolObject { fields, .. }) => match fields.get(key) {
                        Some(WideValue::Int(i)) => *i as f64,
                        _ => 0.0,
                    },
                    _ => 0.0,
                };
                push!(WideValue::Double(coord));
            }
            2 | 4 => {
                let y = match pop!() {
                    WideValue::Int(i) => i,
                    _ => 0,
                };
                let x = match pop!() {
                    WideValue::Int(i) => i,
                    _ => 0,
                };
                let h = pop_ref_handle!("Point.move/setLocation on null");
                if let Some(ArenaPayload::PoolObject { fields, .. }) = arena.get_mut(h) {
                    fields.insert("x".to_string(), WideValue::Int(x));
                    fields.insert("y".to_string(), WideValue::Int(y));
                }
            }
            3 => {
                let dy = match pop!() {
                    WideValue::Int(i) => i,
                    _ => 0,
                };
                let dx = match pop!() {
                    WideValue::Int(i) => i,
                    _ => 0,
                };
                let h = pop_ref_handle!("Point.translate on null");
                if let Some(ArenaPayload::PoolObject { fields, .. }) = arena.get_mut(h) {
                    let cx = match fields.get("x") {
                        Some(WideValue::Int(i)) => *i,
                        _ => 0,
                    };
                    let cy = match fields.get("y") {
                        Some(WideValue::Int(i)) => *i,
                        _ => 0,
                    };
                    fields.insert("x".to_string(), WideValue::Int(cx.wrapping_add(dx)));
                    fields.insert("y".to_string(), WideValue::Int(cy.wrapping_add(dy)));
                }
            }
            5 => {
                let other = pop!();
                let h = pop_ref_handle!("Point.setLocation(Point) on null");
                let (nx, ny) = match other {
                    WideValue::Ref(oh) if is_arena_handle(oh) => match arena.get(oh) {
                        Some(ArenaPayload::PoolObject { fields, .. }) => (
                            match fields.get("x") {
                                Some(WideValue::Int(i)) => *i,
                                _ => 0,
                            },
                            match fields.get("y") {
                                Some(WideValue::Int(i)) => *i,
                                _ => 0,
                            },
                        ),
                        _ => (0, 0),
                    },
                    _ => (0, 0),
                };
                if let Some(ArenaPayload::PoolObject { fields, .. }) = arena.get_mut(h) {
                    fields.insert("x".to_string(), WideValue::Int(nx));
                    fields.insert("y".to_string(), WideValue::Int(ny));
                }
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::Crc32Op(which) => {
            fn crc32_step(mut crc: u32, byte: u8) -> u32 {
                crc ^= u32::from(byte);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
                }
                crc
            }
            match which {
                0 => {
                    let b = match pop!() {
                        WideValue::Int(i) => (i & 0xFF) as u8,
                        _ => 0,
                    };
                    let h = pop_ref_handle!("CRC32.update(int) on null");
                    if let Some(ArenaPayload::Object { args, .. }) = arena.get_mut(h) {
                        let cur = match args.first() {
                            Some(WideValue::Int(i)) => (*i as u32) ^ 0xFFFF_FFFF,
                            _ => 0xFFFF_FFFF,
                        };
                        let next = crc32_step(cur, b) ^ 0xFFFF_FFFF;
                        if args.is_empty() {
                            args.push(WideValue::Int(next as i32));
                        } else {
                            args[0] = WideValue::Int(next as i32);
                        }
                    }
                }
                1 | 2 => {
                    let (off, len) = if which == 2 {
                        let l = match pop!() {
                            WideValue::Int(i) => i.max(0) as usize,
                            _ => 0,
                        };
                        let o = match pop!() {
                            WideValue::Int(i) => i.max(0) as usize,
                            _ => 0,
                        };
                        (o, Some(l))
                    } else {
                        (0, None)
                    };
                    let arr_val = pop!();
                    let h = pop_ref_handle!("CRC32.update(byte[]) on null");
                    let bytes: Vec<u8> = match arr_val {
                        WideValue::Ref(ah) if is_arena_handle(ah) => match arena.get(ah) {
                            Some(ArenaPayload::Array { elements, .. }) => {
                                let start = off.min(elements.len());
                                let end = len
                                    .map(|l| start.saturating_add(l).min(elements.len()))
                                    .unwrap_or(elements.len());
                                elements[start..end]
                                    .iter()
                                    .map(|v| match v {
                                        WideValue::Int(i) => (*i & 0xFF) as u8,
                                        _ => 0,
                                    })
                                    .collect()
                            }
                            _ => Vec::new(),
                        },
                        _ => Vec::new(),
                    };
                    if let Some(ArenaPayload::Object { args, .. }) = arena.get_mut(h) {
                        let mut cur = match args.first() {
                            Some(WideValue::Int(i)) => (*i as u32) ^ 0xFFFF_FFFF,
                            _ => 0xFFFF_FFFF,
                        };
                        for b in bytes {
                            cur = crc32_step(cur, b);
                        }
                        let next = cur ^ 0xFFFF_FFFF;
                        if args.is_empty() {
                            args.push(WideValue::Int(next as i32));
                        } else {
                            args[0] = WideValue::Int(next as i32);
                        }
                    }
                }
                3 => {
                    let h = pop_ref_handle!("CRC32.getValue on null");
                    let crc = match arena.get(h) {
                        Some(ArenaPayload::Object { args, .. }) => match args.first() {
                            Some(WideValue::Int(i)) => u64::from(*i as u32) as i64,
                            _ => 0,
                        },
                        _ => 0,
                    };
                    push!(WideValue::Long(crc));
                }
                4 => {
                    let h = pop_ref_handle!("CRC32.reset on null");
                    if let Some(ArenaPayload::Object { args, .. }) = arena.get_mut(h) {
                        if args.is_empty() {
                            args.push(WideValue::Int(0));
                        } else {
                            args[0] = WideValue::Int(0);
                        }
                    }
                }
                _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
            }
        }
        RuntimeStdOp::GsonToJsonAppendable => {
            let appendable = pop!();
            let val = pop!();
            let gh = pop_ref_handle!("Gson.toJson(Appendable) on null");
            let _serialize_nulls = match arena.get(gh) {
                Some(ArenaPayload::Gson {
                    serialize_nulls, ..
                }) => *serialize_nulls,
                _ => false,
            };
            let mut out = String::new();
            gson_serialize_value(&val, arena, &mut out, 0)?;
            if let WideValue::Ref(ah) = appendable {
                match arena.get_mut(ah) {
                    Some(ArenaPayload::StringBuilder { buf }) => {
                        if buf.len().saturating_add(out.len()) > MAX_STRING_LEN {
                            return Err(VmError::ArenaExhausted("Gson.toJson StringBuilder cap"));
                        }
                        buf.push_str(&out);
                    }
                    Some(ArenaPayload::TextStream { buf, .. }) => {
                        if buf.len().saturating_add(out.len()) > MAX_STRING_LEN {
                            return Err(VmError::ArenaExhausted("Gson.toJson Writer cap"));
                        }
                        buf.push_str(&out);
                    }
                    _ => {}
                }
            }
        }
        RuntimeStdOp::GsonToJsonTyped => {
            let _ty = pop!();
            let val = pop!();
            let gh = pop_ref_handle!("Gson.toJson(Object, Type) on null");
            let _serialize_nulls = match arena.get(gh) {
                Some(ArenaPayload::Gson {
                    serialize_nulls, ..
                }) => *serialize_nulls,
                _ => false,
            };
            let mut out = String::new();
            gson_serialize_value(&val, arena, &mut out, 0)?;
            push!(WideValue::Str(out));
        }
        RuntimeStdOp::GsonHelperParse => {
            let src = pop!();
            let json_str = match &src {
                WideValue::Str(s) => s.clone(),
                WideValue::Ref(h) if *h != 0 => match arena.get(*h) {
                    Some(ArenaPayload::TextStream { buf, cursor, .. }) => {
                        buf.get(*cursor..).unwrap_or("").to_string()
                    }
                    Some(ArenaPayload::Object {
                        descriptor: Some(s),
                        ..
                    }) => s.clone(),
                    _ => wide_value_to_string(&src, arena),
                },
                _ => "{}".to_string(),
            };
            let mut pos = 0;
            let parsed = gson_parse_value(json_str.as_bytes(), &mut pos, arena, 0)?;
            push!(parsed);
        }
        RuntimeStdOp::GsonHelperFromJson => {
            let target_cls = pop!();
            let src = pop!();
            let _gson = pop!();
            let json_str = match &src {
                WideValue::Str(s) => s.clone(),
                WideValue::Ref(h) if *h != 0 => match arena.get(*h) {
                    Some(ArenaPayload::TextStream { buf, cursor, .. }) => {
                        buf.get(*cursor..).unwrap_or("").to_string()
                    }
                    Some(ArenaPayload::Object {
                        descriptor: Some(s),
                        ..
                    }) => s.clone(),
                    _ => wide_value_to_string(&src, arena),
                },
                _ => "null".to_string(),
            };
            let mut pos = 0;
            let parsed = gson_parse_value(json_str.as_bytes(), &mut pos, arena, 0)?;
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
        RuntimeStdOp::CollectorOf4 => {
            let _characteristics = pop!();
            let _combiner = pop!();
            let accumulator = pop!();
            let supplier = pop!();
            let h = arena.alloc_collector(StreamCollectorKind::Custom {
                supplier,
                accumulator,
                finisher: None,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::CollectorOf5 => {
            let _characteristics = pop!();
            let finisher = pop!();
            let _combiner = pop!();
            let accumulator = pop!();
            let supplier = pop!();
            let h = arena.alloc_collector(StreamCollectorKind::Custom {
                supplier,
                accumulator,
                finisher: Some(finisher),
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::StampedLockOp(which) => match which {
            0 => {
                // tryOptimisticRead() -> long
                let lh = pop_ref_handle!("StampedLock.tryOptimisticRead on null");
                let s = match arena.get(lh) {
                    Some(ArenaPayload::StampedLock {
                        stamp,
                        write_locked,
                        ..
                    }) => {
                        if *write_locked {
                            0
                        } else {
                            *stamp
                        }
                    }
                    _ => return Err(VmError::TypeMismatch("StampedLock expected")),
                };
                push!(WideValue::Long(s));
            }
            1 => {
                // validate(long) -> boolean
                let s = match pop!() {
                    WideValue::Long(v) => v,
                    _ => return Err(VmError::TypeMismatch("StampedLock.validate expected long")),
                };
                let lh = pop_ref_handle!("StampedLock.validate on null");
                let ok = match arena.get(lh) {
                    Some(ArenaPayload::StampedLock {
                        stamp,
                        write_locked,
                        ..
                    }) => s != 0 && !*write_locked && s == *stamp,
                    _ => return Err(VmError::TypeMismatch("StampedLock expected")),
                };
                push!(WideValue::Int(i32::from(ok)));
            }
            2 => {
                // readLock / readLockInterruptibly / tryReadLock -> long
                let lh = pop_ref_handle!("StampedLock.readLock on null");
                let s = match arena.get_mut(lh) {
                    Some(ArenaPayload::StampedLock {
                        stamp,
                        read_holds,
                        ..
                    }) => {
                        *read_holds = read_holds.saturating_add(1);
                        *stamp
                    }
                    _ => return Err(VmError::TypeMismatch("StampedLock expected")),
                };
                push!(WideValue::Long(s));
            }
            3 => {
                // writeLock / writeLockInterruptibly / tryWriteLock -> long
                let lh = pop_ref_handle!("StampedLock.writeLock on null");
                let s = match arena.get_mut(lh) {
                    Some(ArenaPayload::StampedLock {
                        stamp,
                        write_locked,
                        ..
                    }) => {
                        *write_locked = true;
                        *stamp = stamp.wrapping_add(2);
                        *stamp
                    }
                    _ => return Err(VmError::TypeMismatch("StampedLock expected")),
                };
                push!(WideValue::Long(s));
            }
            4 => {
                // unlockRead / unlockWrite / unlock(long) -> void
                let _s = match pop!() {
                    WideValue::Long(v) => v,
                    _ => return Err(VmError::TypeMismatch("StampedLock.unlock expected long")),
                };
                let lh = pop_ref_handle!("StampedLock.unlock on null");
                if let Some(ArenaPayload::StampedLock {
                    stamp,
                    read_holds,
                    write_locked,
                }) = arena.get_mut(lh)
                {
                    if *write_locked {
                        *write_locked = false;
                        *stamp = stamp.wrapping_add(2);
                    } else {
                        *read_holds = read_holds.saturating_sub(1);
                    }
                }
            }
            5 => {
                // tryUnlockRead() -> boolean
                let lh = pop_ref_handle!("StampedLock.tryUnlockRead on null");
                let ok = match arena.get_mut(lh) {
                    Some(ArenaPayload::StampedLock { read_holds, .. }) if *read_holds > 0 => {
                        *read_holds -= 1;
                        true
                    }
                    Some(ArenaPayload::StampedLock { .. }) => false,
                    _ => return Err(VmError::TypeMismatch("StampedLock expected")),
                };
                push!(WideValue::Int(i32::from(ok)));
            }
            6 => {
                // tryUnlockWrite() -> boolean
                let lh = pop_ref_handle!("StampedLock.tryUnlockWrite on null");
                let ok = match arena.get_mut(lh) {
                    Some(ArenaPayload::StampedLock {
                        stamp,
                        write_locked,
                        ..
                    }) if *write_locked => {
                        *write_locked = false;
                        *stamp = stamp.wrapping_add(2);
                        true
                    }
                    Some(ArenaPayload::StampedLock { .. }) => false,
                    _ => return Err(VmError::TypeMismatch("StampedLock expected")),
                };
                push!(WideValue::Int(i32::from(ok)));
            }
            7 => {
                // isReadLocked() -> boolean
                let lh = pop_ref_handle!("StampedLock.isReadLocked on null");
                let locked = match arena.get(lh) {
                    Some(ArenaPayload::StampedLock { read_holds, .. }) => *read_holds > 0,
                    _ => return Err(VmError::TypeMismatch("StampedLock expected")),
                };
                push!(WideValue::Int(i32::from(locked)));
            }
            8 => {
                // isWriteLocked() -> boolean
                let lh = pop_ref_handle!("StampedLock.isWriteLocked on null");
                let locked = match arena.get(lh) {
                    Some(ArenaPayload::StampedLock { write_locked, .. }) => *write_locked,
                    _ => return Err(VmError::TypeMismatch("StampedLock expected")),
                };
                push!(WideValue::Int(i32::from(locked)));
            }
            9 => {
                // tryConvertToWriteLock(long) -> long
                let s = match pop!() {
                    WideValue::Long(v) => v,
                    _ => return Err(VmError::TypeMismatch("StampedLock expected long")),
                };
                let lh = pop_ref_handle!("StampedLock.tryConvertToWriteLock on null");
                let out = match arena.get_mut(lh) {
                    Some(ArenaPayload::StampedLock {
                        stamp,
                        read_holds,
                        write_locked,
                    }) => {
                        if s == 0 {
                            0
                        } else if *write_locked && s == *stamp {
                            *stamp
                        } else if s == *stamp {
                            *read_holds = 0;
                            *write_locked = true;
                            *stamp = stamp.wrapping_add(2);
                            *stamp
                        } else {
                            0
                        }
                    }
                    _ => return Err(VmError::TypeMismatch("StampedLock expected")),
                };
                push!(WideValue::Long(out));
            }
            10 => {
                // tryConvertToReadLock(long) -> long
                let s = match pop!() {
                    WideValue::Long(v) => v,
                    _ => return Err(VmError::TypeMismatch("StampedLock expected long")),
                };
                let lh = pop_ref_handle!("StampedLock.tryConvertToReadLock on null");
                let out = match arena.get_mut(lh) {
                    Some(ArenaPayload::StampedLock {
                        stamp,
                        read_holds,
                        write_locked,
                    }) => {
                        if s == 0 || s != *stamp {
                            0
                        } else {
                            if *write_locked {
                                *write_locked = false;
                                *stamp = stamp.wrapping_add(2);
                            }
                            *read_holds = read_holds.saturating_add(1);
                            *stamp
                        }
                    }
                    _ => return Err(VmError::TypeMismatch("StampedLock expected")),
                };
                push!(WideValue::Long(out));
            }
            11 => {
                // tryConvertToOptimisticRead(long) -> long
                let s = match pop!() {
                    WideValue::Long(v) => v,
                    _ => return Err(VmError::TypeMismatch("StampedLock expected long")),
                };
                let lh = pop_ref_handle!("StampedLock.tryConvertToOptimisticRead on null");
                let out = match arena.get_mut(lh) {
                    Some(ArenaPayload::StampedLock {
                        stamp,
                        read_holds,
                        write_locked,
                    }) => {
                        if s == 0 || s != *stamp {
                            0
                        } else {
                            if *write_locked {
                                *write_locked = false;
                                *stamp = stamp.wrapping_add(2);
                            } else {
                                *read_holds = read_holds.saturating_sub(1);
                            }
                            *stamp
                        }
                    }
                    _ => return Err(VmError::TypeMismatch("StampedLock expected")),
                };
                push!(WideValue::Long(out));
            }
            12 | 13 => {
                // asReadLock / asWriteLock / asReadWriteLock
                let _lh = pop_ref_handle!("StampedLock.as*Lock on null");
                let class = if which == 13 {
                    "java/util/concurrent/locks/ReentrantReadWriteLock"
                } else {
                    "java/util/concurrent/locks/ReentrantLock"
                };
                let vh = arena.alloc(ArenaPayload::ReentrantLock {
                    class,
                    hold_count: 0,
                })?;
                push!(WideValue::Ref(vh));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        _ => return Err(VmError::Malformed("unhandled RuntimeStdOp variant")),
    }
    Ok(())
}
