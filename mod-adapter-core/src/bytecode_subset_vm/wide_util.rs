// SPDX-License-Identifier: LGPL-3.0-or-later
//! Widened value helpers used by the interpreter and the pure-JDK executors: equality, hashing,
//! display formatting, and the printf/SLF4J renderers.

use super::*;

pub(super) fn format_concat_value(
    kind: StringConcatArg,
    value: &WideValue,
    arena: &HookArena,
    host: &dyn WideSubsetVmHost,
) -> Result<String, VmError> {
    match (kind, value) {
        (StringConcatArg::Boolean, WideValue::Int(v)) => {
            Ok(if *v != 0 { "true" } else { "false" }.to_string())
        }
        (StringConcatArg::Byte, WideValue::Int(v)) => Ok((*v as i8).to_string()),
        (StringConcatArg::Short, WideValue::Int(v)) => Ok((*v as i16).to_string()),
        (StringConcatArg::Char, WideValue::Int(v)) => {
            let ch = char::from_u32((*v as u16) as u32).unwrap_or('\u{FFFD}');
            Ok(ch.to_string())
        }
        (StringConcatArg::Int, WideValue::Int(v)) => Ok(v.to_string()),
        (StringConcatArg::Long, WideValue::Long(v)) => Ok(v.to_string()),
        (StringConcatArg::Float, WideValue::Float(v)) => Ok(format_java_float(*v)),
        (StringConcatArg::Double, WideValue::Double(v)) => Ok(format_java_double(*v)),
        (StringConcatArg::String | StringConcatArg::Ref, WideValue::Str(s)) => Ok(s.clone()),
        (StringConcatArg::String | StringConcatArg::Ref, WideValue::Ref(0)) => {
            Ok("null".to_string())
        }
        (StringConcatArg::String | StringConcatArg::Ref, WideValue::Ref(handle)) => {
            if is_arena_handle(*handle) {
                match arena.get(*handle) {
                    Some(ArenaPayload::StringBuilder { buf }) => return Ok(buf.clone()),
                    Some(ArenaPayload::EnumInstance { name, .. }) => return Ok(name.clone()),
                    Some(ArenaPayload::Boxed { class, value }) => {
                        let k = match *class {
                            "java/lang/Boolean" => StringConcatArg::Boolean,
                            "java/lang/Character" => StringConcatArg::Char,
                            "java/lang/Byte" => StringConcatArg::Byte,
                            "java/lang/Short" => StringConcatArg::Short,
                            "java/lang/Integer" => StringConcatArg::Int,
                            "java/lang/Long" => StringConcatArg::Long,
                            "java/lang/Float" => StringConcatArg::Float,
                            "java/lang/Double" => StringConcatArg::Double,
                            _ => StringConcatArg::Ref,
                        };
                        return format_concat_value(k, value, arena, host);
                    }
                    Some(ArenaPayload::Optional { value: None }) => {
                        return Ok("Optional.empty".to_string());
                    }
                    Some(ArenaPayload::Optional { value: Some(inner) }) => {
                        let inner_s = format_concat_value(StringConcatArg::Ref, inner, arena, host)?;
                        return Ok(format!("Optional[{inner_s}]"));
                    }
                    Some(ArenaPayload::Object { class, args, .. })
                        if standard_jdk_supertypes(class)
                            .is_some_and(|s| s.contains(&"java/lang/Throwable"))
                            || class == "java/lang/Throwable" =>
                    {
                        let dotted = class.replace('/', ".");
                        if let Some(WideValue::Str(msg)) = args.first() {
                            return Ok(format!("{dotted}: {msg}"));
                        }
                        return Ok(dotted);
                    }
                    _ => {}
                }
            }
            if let Some(cls) = resolve_runtime_class(value, arena, host) {
                Ok(format!("{}@{:x}", cls.replace('/', "."), handle))
            } else {
                Ok(format!("ref@{handle:x}"))
            }
        }
        _ => Err(VmError::TypeMismatch("StringConcatFactory argument kind")),
    }
}

pub(super) fn wide_values_equal(a: &WideValue, b: &WideValue, arena: &HookArena) -> bool {
    wide_values_equal_depth(a, b, arena, 0)
}

pub(super) fn wide_values_equal_depth(a: &WideValue, b: &WideValue, arena: &HookArena, depth: usize) -> bool {
    if depth > 8 {
        return false;
    }
    match (a, b) {
        (WideValue::Int(x), WideValue::Int(y)) => x == y,
        (WideValue::Long(x), WideValue::Long(y)) => x == y,
        (WideValue::Float(x), WideValue::Float(y)) => x.to_bits() == y.to_bits(),
        (WideValue::Double(x), WideValue::Double(y)) => x.to_bits() == y.to_bits(),
        (WideValue::Str(x), WideValue::Str(y)) => x == y,
        (WideValue::Ref(0), WideValue::Ref(0)) => true,
        (WideValue::Ref(x), WideValue::Ref(y)) if x == y => true,
        (WideValue::Ref(x), WideValue::Ref(y)) if is_arena_handle(*x) && is_arena_handle(*y) => {
            match (arena.get(*x), arena.get(*y)) {
                (
                    Some(ArenaPayload::Boxed { class: c1, value: v1 }),
                    Some(ArenaPayload::Boxed { class: c2, value: v2 }),
                ) => c1 == c2 && v1 == v2,
                (
                    Some(ArenaPayload::Optional { value: v1 }),
                    Some(ArenaPayload::Optional { value: v2 }),
                ) => match (v1, v2) {
                    (None, None) => true,
                    (Some(a1), Some(a2)) => wide_values_equal_depth(a1, a2, arena, depth + 1),
                    _ => false,
                },
                (
                    Some(ArenaPayload::List { items: l1, .. }),
                    Some(ArenaPayload::List { items: l2, .. }),
                ) => {
                    l1.len() == l2.len()
                        && l1
                            .iter()
                            .zip(l2.iter())
                            .all(|(i1, i2)| wide_values_equal_depth(i1, i2, arena, depth + 1))
                }
                (
                    Some(ArenaPayload::Set { items: s1, .. }),
                    Some(ArenaPayload::Set { items: s2, .. }),
                ) => {
                    s1.len() == s2.len()
                        && s1.iter().all(|i1| {
                            s2.iter()
                                .any(|i2| wide_values_equal_depth(i1, i2, arena, depth + 1))
                        })
                }
                (
                    Some(ArenaPayload::EnumInstance {
                        class: c1,
                        ordinal: o1,
                        ..
                    }),
                    Some(ArenaPayload::EnumInstance {
                        class: c2,
                        ordinal: o2,
                        ..
                    }),
                ) => c1 == c2 && o1 == o2,
                (
                    Some(ArenaPayload::ClassToken { class: c1 }),
                    Some(ArenaPayload::ClassToken { class: c2 }),
                ) => c1 == c2,
                (
                    Some(ArenaPayload::ConstToken { class: c1, tag: t1 }),
                    Some(ArenaPayload::ConstToken { class: c2, tag: t2 }),
                ) => c1 == c2 && t1 == t2,
                (
                    Some(ArenaPayload::PathValue { path: p1 }),
                    Some(ArenaPayload::PathValue { path: p2 }),
                ) => p1 == p2,
                (
                    Some(ArenaPayload::PackageToken { name: n1 }),
                    Some(ArenaPayload::PackageToken { name: n2 }),
                ) => n1 == n2,
                (
                    Some(ArenaPayload::UriValue { raw: r1 }),
                    Some(ArenaPayload::UriValue { raw: r2 }),
                ) => r1 == r2,
                (
                    Some(ArenaPayload::AsmType { descriptor: d1 }),
                    Some(ArenaPayload::AsmType { descriptor: d2 }),
                ) => d1 == d2,
                (
                    Some(ArenaPayload::AtomicDoubleCell { value: v1 }),
                    Some(ArenaPayload::AtomicDoubleCell { value: v2 }),
                ) => v1.to_bits() == v2.to_bits(),
                _ => false,
            }
        }
        _ => false,
    }
}

pub(super) fn java_string_hash(s: &str) -> i32 {
    let mut h: i32 = 0;
    for unit in s.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    h
}

pub(super) fn wide_value_hash(v: &WideValue, arena: &HookArena) -> i32 {
    match v {
        WideValue::Int(x) => *x,
        WideValue::Long(x) => (*x ^ ((*x as u64) >> 32) as i64) as i32,
        WideValue::Float(x) => x.to_bits() as i32,
        WideValue::Double(x) => {
            let b = x.to_bits();
            (b ^ (b >> 32)) as i32
        }
        WideValue::Str(s) => java_string_hash(s),
        WideValue::Ref(0) => 0,
        WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
            Some(ArenaPayload::Boxed { value, .. }) => wide_value_hash(value, arena),
            Some(ArenaPayload::EnumInstance { ordinal, .. }) => *ordinal,
            Some(ArenaPayload::ClassToken { class }) => java_string_hash(class),
            Some(ArenaPayload::ConstToken { tag, .. }) => java_string_hash(tag),
            Some(ArenaPayload::PathValue { path }) => java_string_hash(path),
            Some(ArenaPayload::PackageToken { name }) => java_string_hash(name),
            Some(ArenaPayload::UriValue { raw }) => java_string_hash(raw),
            Some(ArenaPayload::AsmType { descriptor }) => java_string_hash(descriptor),
            Some(ArenaPayload::AtomicDoubleCell { value }) => {
                let b = value.to_bits();
                (b ^ (b >> 32)) as i32
            }
            Some(ArenaPayload::Optional { value: Some(inner) }) => wide_value_hash(inner, arena),
            Some(ArenaPayload::Optional { value: None }) => 0,
            _ => *h as i32,
        },
        WideValue::Ref(h) => *h as i32,
    }
}

pub(super) fn extract_char_sequence(v: &WideValue, arena: &HookArena) -> Result<String, VmError> {
    match v {
        WideValue::Str(s) => Ok(s.clone()),
        WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
            Some(ArenaPayload::StringBuilder { buf }) => Ok(buf.clone()),
            _ => Err(VmError::TypeMismatch("expected CharSequence")),
        },
        _ => Err(VmError::TypeMismatch("expected CharSequence")),
    }
}

pub(super) fn extract_collection_items(v: &WideValue, arena: &HookArena) -> Result<Vec<WideValue>, VmError> {
    let WideValue::Ref(h) = v else {
        return Err(VmError::TypeMismatch("expected Collection reference"));
    };
    match arena.get(*h) {
        Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
            Ok(items.clone())
        }
        _ => Err(VmError::TypeMismatch("expected hook-local Collection")),
    }
}

pub(super) fn extract_map_entries(
    v: &WideValue,
    arena: &HookArena,
) -> Result<Vec<(WideValue, WideValue)>, VmError> {
    let WideValue::Ref(h) = v else {
        return Err(VmError::TypeMismatch("expected Map reference"));
    };
    match arena.get(*h) {
        Some(ArenaPayload::Map { entries, .. }) => Ok(entries.clone()),
        _ => Err(VmError::TypeMismatch("expected hook-local Map")),
    }
}

pub(super) fn extract_throwable_message(v: &WideValue, arena: &HookArena) -> Option<String> {
    let WideValue::Ref(h) = v else {
        return None;
    };
    if !is_arena_handle(*h) {
        return None;
    }
    match arena.get(*h) {
        Some(ArenaPayload::Object { args, .. }) => match args.first() {
            Some(WideValue::Str(s)) => Some(s.clone()),
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn wide_value_to_display(v: &WideValue, arena: &HookArena) -> String {
    match v {
        WideValue::Int(x) => x.to_string(),
        WideValue::Long(x) => x.to_string(),
        WideValue::Float(x) => format_java_float(*x),
        WideValue::Double(x) => format_java_double(*x),
        WideValue::Str(s) => s.clone(),
        WideValue::Ref(0) => "null".to_string(),
        WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
            Some(ArenaPayload::Boxed {
                class: "java/lang/Boolean",
                value: WideValue::Int(v),
            }) => if *v != 0 { "true" } else { "false" }.to_string(),
            Some(ArenaPayload::Boxed {
                class: "java/lang/Character",
                value: WideValue::Int(v),
            }) => char::from_u32(*v as u32)
                .map(|c| c.to_string())
                .unwrap_or_default(),
            Some(ArenaPayload::Boxed { value, .. }) => wide_value_to_display(value, arena),
            Some(ArenaPayload::StringBuilder { buf }) => buf.clone(),
            Some(ArenaPayload::EnumInstance { name, .. }) => name.clone(),
            Some(ArenaPayload::ClassToken { class }) => {
                format!("class {}", class.replace('/', "."))
            }
            Some(ArenaPayload::ConstToken { tag, .. }) => (*tag).to_string(),
            Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                let mut out = String::from("[");
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(&wide_value_to_display(item, arena));
                    if out.len() > MAX_STRING_LEN {
                        break;
                    }
                }
                out.push(']');
                out
            }
            Some(ArenaPayload::Optional { value: Some(inner) }) => {
                format!("Optional[{}]", wide_value_to_display(inner, arena))
            }
            Some(ArenaPayload::Optional { value: None }) => "Optional.empty".to_string(),
            Some(ArenaPayload::PathValue { path }) => path.clone(),
            Some(ArenaPayload::PackageToken { name }) => format!("package {name}"),
            Some(ArenaPayload::TextStream { buf, .. }) => buf.clone(),
            Some(ArenaPayload::UriValue { raw }) => raw.clone(),
            Some(ArenaPayload::AsmType { descriptor }) => descriptor.clone(),
            Some(ArenaPayload::AtomicDoubleCell { value }) => value.to_string(),
            Some(ArenaPayload::ResourceBundleVal { base_name, .. }) => {
                format!("ResourceBundle[{base_name}]")
            }
            Some(ArenaPayload::AnnotationProxy {
                annotation_class, ..
            }) => format!("@{annotation_class}"),
            Some(other) => format!("{}@arena:{h:x}", other.runtime_class()),
            None => format!("ref@{h:x}"),
        },
        WideValue::Ref(h) => format!("host@{h:x}"),
    }
}

pub(super) fn wide_value_to_string(v: &WideValue, arena: &HookArena) -> String {
    wide_value_to_display(v, arena)
}

pub(super) fn wide_value_as_i64(v: &WideValue, arena: &HookArena) -> Option<i64> {
    match v {
        WideValue::Int(x) => Some(i64::from(*x)),
        WideValue::Long(x) => Some(*x),
        WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
            Some(ArenaPayload::Boxed {
                value: WideValue::Int(x),
                ..
            }) => Some(i64::from(*x)),
            Some(ArenaPayload::Boxed {
                value: WideValue::Long(x),
                ..
            }) => Some(*x),
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn wide_value_as_f64(v: &WideValue, arena: &HookArena) -> Option<f64> {
    match v {
        WideValue::Float(x) => Some(f64::from(*x)),
        WideValue::Double(x) => Some(*x),
        WideValue::Int(x) => Some(f64::from(*x)),
        WideValue::Long(x) => Some(*x as f64),
        WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
            Some(ArenaPayload::Boxed { value, .. }) => wide_value_as_f64(value, arena),
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn wide_value_as_bool(v: &WideValue, arena: &HookArena) -> bool {
    match v {
        WideValue::Int(x) => *x != 0,
        WideValue::Ref(0) => false,
        WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
            Some(ArenaPayload::Boxed {
                class: "java/lang/Boolean",
                value: WideValue::Int(x),
            }) => *x != 0,
            _ => true,
        },
        _ => true,
    }
}

/// Pure bounded `String.format` / `String.formatted` formatter (capped at `MAX_STRING_LEN`).
pub(super) fn format_java_printf(
    fmt: &str,
    args: &[WideValue],
    arena: &HookArena,
) -> Result<String, VmError> {
    let bytes = fmt.as_bytes();
    let mut out = String::new();
    let mut i = 0usize;
    let mut arg_idx = 0usize;
    while i < bytes.len() {
        if out.len() > MAX_STRING_LEN {
            return Err(VmError::StringTooLong {
                len: out.len(),
                max: MAX_STRING_LEN,
            });
        }
        if bytes[i] != b'%' {
            let Some(ch) = fmt[i..].chars().next() else {
                break;
            };
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        i += 1;
        if i >= bytes.len() {
            return Err(VmError::TypeMismatch("String.format trailing '%'"));
        }
        if bytes[i] == b'%' {
            out.push('%');
            i += 1;
            continue;
        }
        if bytes[i] == b'n' {
            out.push('\n');
            i += 1;
            continue;
        }
        // Optional argument index (`1$`), flags (`-+# 0,(`), width, `.precision`.
        let mut explicit_idx: Option<usize> = None;
        let scan_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'$' && i > scan_start {
            if let Ok(n) = fmt[scan_start..i].parse::<usize>() {
                if n > 0 {
                    explicit_idx = Some(n - 1);
                }
            }
            i += 1;
        } else {
            i = scan_start;
        }
        let mut zero_pad = false;
        while i < bytes.len() && matches!(bytes[i], b'-' | b'+' | b'#' | b' ' | b'0' | b',' | b'(') {
            if bytes[i] == b'0' {
                zero_pad = true;
            }
            i += 1;
        }
        let w_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        let width: usize = fmt[w_start..i].parse().unwrap_or(0).min(64);
        let mut precision: Option<usize> = None;
        if i < bytes.len() && bytes[i] == b'.' {
            i += 1;
            let p_start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            precision = Some(fmt[p_start..i].parse().unwrap_or(0).min(32));
        }
        if i >= bytes.len() {
            return Err(VmError::TypeMismatch("String.format truncated specifier"));
        }
        let spec = bytes[i] as char;
        i += 1;
        let idx = match explicit_idx {
            Some(k) => k,
            None => {
                let k = arg_idx;
                arg_idx += 1;
                k
            }
        };
        let Some(val) = args.get(idx) else {
            return Err(VmError::TypeMismatch("String.format missing format argument"));
        };
        let mut piece = match spec {
            's' => wide_value_to_display(val, arena),
            'S' => wide_value_to_display(val, arena).to_ascii_uppercase(),
            'b' => if wide_value_as_bool(val, arena) { "true" } else { "false" }.to_string(),
            'B' => if wide_value_as_bool(val, arena) { "TRUE" } else { "FALSE" }.to_string(),
            'd' => wide_value_as_i64(val, arena)
                .ok_or(VmError::TypeMismatch("String.format %d non-integer"))?
                .to_string(),
            'x' => format!(
                "{:x}",
                wide_value_as_i64(val, arena)
                    .ok_or(VmError::TypeMismatch("String.format %x non-integer"))?
            ),
            'X' => format!(
                "{:X}",
                wide_value_as_i64(val, arena)
                    .ok_or(VmError::TypeMismatch("String.format %X non-integer"))?
            ),
            'o' => format!(
                "{:o}",
                wide_value_as_i64(val, arena)
                    .ok_or(VmError::TypeMismatch("String.format %o non-integer"))?
            ),
            'c' | 'C' => {
                let code = wide_value_as_i64(val, arena)
                    .ok_or(VmError::TypeMismatch("String.format %c non-char"))? as u32;
                let ch = char::from_u32(code).unwrap_or('\u{FFFD}');
                if spec == 'C' {
                    ch.to_uppercase().to_string()
                } else {
                    ch.to_string()
                }
            }
            'f' | 'e' | 'E' | 'g' | 'G' => {
                let f = wide_value_as_f64(val, arena)
                    .ok_or(VmError::TypeMismatch("String.format %f non-float"))?;
                let prec = precision.unwrap_or(6);
                format!("{f:.prec$}")
            }
            _ => return Err(VmError::TypeMismatch("String.format unsupported specifier")),
        };
        if width > piece.len() {
            let pad = if zero_pad { '0' } else { ' ' };
            let prefix: String = std::iter::repeat_n(pad, width - piece.len()).collect();
            piece = format!("{prefix}{piece}");
        }
        out.push_str(&piece);
    }
    if out.len() > MAX_STRING_LEN {
        return Err(VmError::StringTooLong {
            len: out.len(),
            max: MAX_STRING_LEN,
        });
    }
    Ok(out)
}

pub(super) fn format_slf4j_message(template: &str, args: &[WideValue], arena: &HookArena) -> String {
    let mut out = String::new();
    let mut arg_idx = 0usize;
    let mut rest = template;
    while let Some(pos) = rest.find("{}") {
        out.push_str(&rest[..pos]);
        if let Some(arg) = args.get(arg_idx) {
            out.push_str(&wide_value_to_display(arg, arena));
            arg_idx += 1;
        } else {
            out.push_str("{}");
        }
        rest = &rest[pos + 2..];
        if out.len() >= MAX_STRING_LEN {
            return out;
        }
    }
    out.push_str(rest);
    out
}
