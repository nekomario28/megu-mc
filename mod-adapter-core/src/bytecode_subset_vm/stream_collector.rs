// SPDX-License-Identifier: LGPL-3.0-or-later
//! Stream collector execution and the bounded Gson value bridge (serialize/parse) the pure-JDK
//! executors call.

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn run_stream_collector(
    kind: &StreamCollectorKind,
    items: Vec<WideValue>,
    caller: &VerifiedMethod,
    host: &mut dyn WideSubsetVmHost,
    fuel: u32,
    executed: &mut u32,
    arena: &mut HookArena,
    depth: usize,
) -> Result<WideValue, VmError> {
    if depth >= MAX_LAMBDA_CALL_DEPTH {
        return Err(VmError::CallDepthExceeded {
            depth,
            max: MAX_LAMBDA_CALL_DEPTH,
        });
    }
    match kind {
        StreamCollectorKind::ToList | StreamCollectorKind::ToUnmodifiableList => {
            Ok(WideValue::Ref(arena.alloc_list("java/util/ArrayList", items)?))
        }
        StreamCollectorKind::ToSet | StreamCollectorKind::ToUnmodifiableSet => {
            let mut uniq: Vec<WideValue> = Vec::new();
            for item in items {
                if !uniq.iter().any(|x| wide_values_equal(x, &item, arena)) {
                    uniq.push(item);
                }
            }
            Ok(WideValue::Ref(arena.alloc_set("java/util/LinkedHashSet", uniq)?))
        }
        StreamCollectorKind::Joining {
            delimiter,
            prefix,
            suffix,
        } => {
            let mut out = String::from(prefix.as_str());
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push_str(delimiter);
                }
                out.push_str(&wide_value_to_string(item, arena));
                if out.len() > MAX_STRING_LEN {
                    return Err(VmError::StringTooLong {
                        len: out.len(),
                        max: MAX_STRING_LEN,
                    });
                }
            }
            out.push_str(suffix);
            Ok(WideValue::Str(out))
        }
        StreamCollectorKind::ToMap {
            key_fn,
            val_fn,
            merge_fn,
        } => {
            let mut entries: Vec<(WideValue, WideValue)> = Vec::new();
            for item in items {
                let k = invoke_arena_lambda(
                    key_fn,
                    None,
                    std::slice::from_ref(&item),
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth + 1,
                )?
                .ok_or(VmError::TypeMismatch("Collectors.toMap keyFn returned void"))?;
                let v = invoke_arena_lambda(
                    val_fn,
                    None,
                    &[item],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth + 1,
                )?
                .ok_or(VmError::TypeMismatch("Collectors.toMap valFn returned void"))?;
                if let Some(pos) = entries
                    .iter()
                    .position(|(ek, _)| wide_values_equal(ek, &k, arena))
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
                        depth + 1,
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
            Ok(WideValue::Ref(arena.alloc_map("java/util/HashMap", entries)?))
        }
        StreamCollectorKind::GroupingBy {
            classifier,
            downstream,
        } => {
            let mut groups: Vec<(WideValue, Vec<WideValue>)> = Vec::new();
            for item in items {
                let key = invoke_arena_lambda(
                    classifier,
                    None,
                    std::slice::from_ref(&item),
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth + 1,
                )?
                .ok_or(VmError::TypeMismatch("groupingBy classifier returned void"))?;
                if let Some(pos) = groups
                    .iter()
                    .position(|(gk, _)| wide_values_equal(gk, &key, arena))
                {
                    groups[pos].1.push(item);
                } else {
                    if groups.len() >= MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::ArenaExhausted("groupingBy map cap"));
                    }
                    groups.push((key, vec![item]));
                }
            }
            let mut entries = Vec::with_capacity(groups.len());
            for (k, bucket) in groups {
                let v = if let Some(ref ds) = downstream {
                    run_stream_collector(ds, bucket, caller, host, fuel, executed, arena, depth + 1)?
                } else {
                    WideValue::Ref(arena.alloc_list("java/util/ArrayList", bucket)?)
                };
                entries.push((k, v));
            }
            Ok(WideValue::Ref(arena.alloc_map("java/util/HashMap", entries)?))
        }
        StreamCollectorKind::Mapping { mapper, downstream } => {
            let mut mapped = Vec::with_capacity(items.len());
            for item in items {
                let m = invoke_arena_lambda(
                    mapper,
                    None,
                    &[item],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth + 1,
                )?
                .ok_or(VmError::TypeMismatch("Collectors.mapping returned void"))?;
                mapped.push(m);
            }
            run_stream_collector(
                downstream, mapped, caller, host, fuel, executed, arena, depth + 1,
            )
        }
        StreamCollectorKind::PartitioningBy { predicate } => {
            let mut trues = Vec::new();
            let mut falses = Vec::new();
            for item in items {
                let keep = invoke_arena_lambda(
                    predicate,
                    None,
                    std::slice::from_ref(&item),
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth + 1,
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
            Ok(WideValue::Ref(arena.alloc_map(
                "java/util/HashMap",
                vec![(kt, lt), (kf, lf)],
            )?))
        }
        StreamCollectorKind::Counting => Ok(WideValue::Ref(
            arena.alloc_boxed("java/lang/Long", WideValue::Long(items.len() as i64))?,
        )),
        StreamCollectorKind::CollectingAndThen {
            downstream,
            finisher,
        } => {
            let mid = run_stream_collector(
                downstream,
                items,
                caller,
                host,
                fuel,
                executed,
                arena,
                depth + 1,
            )?;
            Ok(invoke_arena_lambda(
                finisher,
                None,
                &[mid],
                caller,
                host,
                fuel,
                executed,
                arena,
                depth + 1,
            )?
            .unwrap_or(WideValue::Ref(0)))
        }
        StreamCollectorKind::Custom {
            supplier,
            accumulator,
            finisher,
        } => {
            let mut acc = invoke_arena_lambda(
                supplier,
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
                    accumulator,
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
                    fin,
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
            Ok(acc)
        }
    }
}

/// Pure bounded in-memory JSON serialization for `Gson.toJson` (depth cap 32).
pub(super) fn gson_serialize_value(
    val: &WideValue,
    arena: &HookArena,
    out: &mut String,
    depth: usize,
) -> Result<(), VmError> {
    if depth > 32 {
        return Err(VmError::ArenaExhausted("Gson.toJson nesting depth > 32"));
    }
    if out.len() > MAX_STRING_LEN {
        return Err(VmError::StringTooLong {
            len: out.len(),
            max: MAX_STRING_LEN,
        });
    }
    let write_escaped = |s: &str, buf: &mut String| {
        buf.push('"');
        for ch in s.chars() {
            match ch {
                '"' => buf.push_str("\\\""),
                '\\' => buf.push_str("\\\\"),
                '\n' => buf.push_str("\\n"),
                '\r' => buf.push_str("\\r"),
                '\t' => buf.push_str("\\t"),
                c if (c as u32) < 0x20 => {
                    use std::fmt::Write;
                    let _ = write!(buf, "\\u{:04x}", c as u32);
                }
                c => buf.push(c),
            }
        }
        buf.push('"');
    };
    match val {
        WideValue::Int(i) => out.push_str(&i.to_string()),
        WideValue::Long(l) => out.push_str(&l.to_string()),
        WideValue::Float(f) if f.is_finite() => out.push_str(&f.to_string()),
        WideValue::Double(d) if d.is_finite() => out.push_str(&d.to_string()),
        WideValue::Float(_) | WideValue::Double(_) => out.push_str("null"),
        WideValue::Str(s) => write_escaped(s, out),
        WideValue::Ref(0) => out.push_str("null"),
        WideValue::Ref(h) => match arena.get(*h) {
            Some(ArenaPayload::Boxed { class, value }) => {
                if *class == "java/lang/Boolean" {
                    out.push_str(if matches!(value, WideValue::Int(i) if *i != 0) {
                        "true"
                    } else {
                        "false"
                    });
                } else {
                    gson_serialize_value(value, arena, out, depth + 1)?;
                }
            }
            Some(ArenaPayload::List { items, .. }) | Some(ArenaPayload::Set { items, .. }) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    gson_serialize_value(item, arena, out, depth + 1)?;
                }
                out.push(']');
            }
            Some(ArenaPayload::Array { elements, .. }) => {
                out.push('[');
                for (i, item) in elements.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    gson_serialize_value(item, arena, out, depth + 1)?;
                }
                out.push(']');
            }
            Some(ArenaPayload::Map { entries, .. }) => {
                out.push('{');
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_escaped(&wide_value_to_string(k, arena), out);
                    out.push(':');
                    gson_serialize_value(v, arena, out, depth + 1)?;
                }
                out.push('}');
            }
            Some(ArenaPayload::PoolObject { fields, .. }) => {
                out.push('{');
                for (i, (k, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_escaped(k, out);
                    out.push(':');
                    gson_serialize_value(v, arena, out, depth + 1)?;
                }
                out.push('}');
            }
            Some(ArenaPayload::EnumInstance { name, .. }) => write_escaped(name, out),
            Some(ArenaPayload::StringBuilder { buf }) => write_escaped(buf, out),
            _ => out.push_str("{}"),
        },
    }
    Ok(())
}

/// Pure bounded recursive-descent JSON parser into HookArena primitives/lists/maps.
pub(super) fn gson_parse_value(
    bytes: &[u8],
    pos: &mut usize,
    arena: &mut HookArena,
    depth: usize,
) -> Result<WideValue, VmError> {
    if depth > 32 {
        return Err(VmError::ArenaExhausted("Gson.fromJson nesting depth > 32"));
    }
    while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
        *pos += 1;
    }
    if *pos >= bytes.len() {
        return Ok(WideValue::Ref(0));
    }
    match bytes[*pos] {
        b'n' if bytes[*pos..].starts_with(b"null") => {
            *pos += 4;
            Ok(WideValue::Ref(0))
        }
        b't' if bytes[*pos..].starts_with(b"true") => {
            *pos += 4;
            Ok(WideValue::Ref(
                arena.alloc_boxed("java/lang/Boolean", WideValue::Int(1))?,
            ))
        }
        b'f' if bytes[*pos..].starts_with(b"false") => {
            *pos += 5;
            Ok(WideValue::Ref(
                arena.alloc_boxed("java/lang/Boolean", WideValue::Int(0))?,
            ))
        }
        b'"' => {
            *pos += 1;
            let mut s = String::new();
            while *pos < bytes.len() {
                let c = bytes[*pos];
                *pos += 1;
                if c == b'"' {
                    return Ok(WideValue::Str(s));
                }
                if c == b'\\' && *pos < bytes.len() {
                    let esc = bytes[*pos];
                    *pos += 1;
                    match esc {
                        b'"' => s.push('"'),
                        b'\\' => s.push('\\'),
                        b'/' => s.push('/'),
                        b'n' => s.push('\n'),
                        b'r' => s.push('\r'),
                        b't' => s.push('\t'),
                        other => s.push(other as char),
                    }
                } else {
                    s.push(c as char);
                }
                if s.len() > MAX_STRING_LEN {
                    return Err(VmError::StringTooLong {
                        len: s.len(),
                        max: MAX_STRING_LEN,
                    });
                }
            }
            Err(VmError::TypeMismatch("unterminated JSON string"))
        }
        b'[' => {
            *pos += 1;
            let mut items = Vec::new();
            loop {
                while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
                    *pos += 1;
                }
                if *pos < bytes.len() && bytes[*pos] == b']' {
                    *pos += 1;
                    break;
                }
                if items.len() >= MAX_ARENA_ARRAY_LEN {
                    return Err(VmError::ArenaExhausted("Gson array cap"));
                }
                items.push(gson_parse_value(bytes, pos, arena, depth + 1)?);
                while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
                    *pos += 1;
                }
                if *pos < bytes.len() && bytes[*pos] == b',' {
                    *pos += 1;
                } else if *pos < bytes.len() && bytes[*pos] == b']' {
                    *pos += 1;
                    break;
                } else {
                    return Err(VmError::TypeMismatch("malformed JSON array"));
                }
            }
            Ok(WideValue::Ref(arena.alloc_list("java/util/ArrayList", items)?))
        }
        b'{' => {
            *pos += 1;
            let mut entries = Vec::new();
            loop {
                while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
                    *pos += 1;
                }
                if *pos < bytes.len() && bytes[*pos] == b'}' {
                    *pos += 1;
                    break;
                }
                let key = gson_parse_value(bytes, pos, arena, depth + 1)?;
                while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
                    *pos += 1;
                }
                if *pos >= bytes.len() || bytes[*pos] != b':' {
                    return Err(VmError::TypeMismatch("malformed JSON object missing ':'"));
                }
                *pos += 1;
                let val = gson_parse_value(bytes, pos, arena, depth + 1)?;
                if entries.len() >= MAX_ARENA_ARRAY_LEN {
                    return Err(VmError::ArenaExhausted("Gson object cap"));
                }
                entries.push((key, val));
                while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
                    *pos += 1;
                }
                if *pos < bytes.len() && bytes[*pos] == b',' {
                    *pos += 1;
                } else if *pos < bytes.len() && bytes[*pos] == b'}' {
                    *pos += 1;
                    break;
                } else {
                    return Err(VmError::TypeMismatch("malformed JSON object"));
                }
            }
            Ok(WideValue::Ref(
                arena.alloc_map("java/util/LinkedHashMap", entries)?,
            ))
        }
        b'-' | b'0'..=b'9' => {
            let start = *pos;
            while *pos < bytes.len()
                && matches!(bytes[*pos], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
            {
                *pos += 1;
            }
            let num_str = std::str::from_utf8(&bytes[start..*pos])
                .map_err(|_| VmError::TypeMismatch("invalid JSON number"))?;
            if let Ok(iv) = num_str.parse::<i64>() {
                if let Ok(i32v) = i32::try_from(iv) {
                    Ok(WideValue::Ref(
                        arena.alloc_boxed("java/lang/Integer", WideValue::Int(i32v))?,
                    ))
                } else {
                    Ok(WideValue::Ref(
                        arena.alloc_boxed("java/lang/Long", WideValue::Long(iv))?,
                    ))
                }
            } else if let Ok(dv) = num_str.parse::<f64>() {
                Ok(WideValue::Ref(
                    arena.alloc_boxed("java/lang/Double", WideValue::Double(dv))?,
                ))
            } else {
                Err(VmError::TypeMismatch("unparseable JSON number"))
            }
        }
        _ => Err(VmError::TypeMismatch("unexpected JSON token")),
    }
}
