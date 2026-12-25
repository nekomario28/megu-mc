// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure-JDK opcode execution, part 1: Objects/String/boxing, the bounded hook-local collection,
//! StringBuilder, Optional, and Enum families, and `ClassToken`/`String.format`.

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_pure_jdk_op(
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
        PureJdkOp::ObjectsRequireNonNull => {
            let obj = pop!();
            if matches!(obj, WideValue::Ref(0)) || !obj.is_ref_kind() {
                return Err(VmError::TypeMismatch("Objects.requireNonNull got null"));
            }
            push!(obj);
        }
        PureJdkOp::ObjectsRequireNonNullMsg => {
            let _msg = pop!();
            let obj = pop!();
            if matches!(obj, WideValue::Ref(0)) || !obj.is_ref_kind() {
                return Err(VmError::TypeMismatch("Objects.requireNonNull got null"));
            }
            push!(obj);
        }
        PureJdkOp::KotlinCheckNotNull => {
            let _name = pop!();
            let obj = pop!();
            if matches!(obj, WideValue::Ref(0)) || !obj.is_ref_kind() {
                return Err(VmError::TypeMismatch("Kotlin Intrinsics null check failed"));
            }
        }
        PureJdkOp::KotlinCheckNotNull1 => {
            let obj = pop!();
            if matches!(obj, WideValue::Ref(0)) || !obj.is_ref_kind() {
                return Err(VmError::TypeMismatch("Kotlin Intrinsics null check failed"));
            }
        }
        PureJdkOp::ObjectsEquals => {
            let b = pop!();
            let a = pop!();
            push!(WideValue::Int(i32::from(wide_values_equal(&a, &b, arena))));
        }
        PureJdkOp::ObjectsIsNull => {
            let obj = pop!();
            push!(WideValue::Int(i32::from(matches!(obj, WideValue::Ref(0)))));
        }
        PureJdkOp::ObjectsNonNull => {
            let obj = pop!();
            push!(WideValue::Int(i32::from(!matches!(obj, WideValue::Ref(0)))));
        }
        PureJdkOp::ObjectsHashCode => {
            let obj = pop!();
            push!(WideValue::Int(wide_value_hash(&obj, arena)));
        }
        PureJdkOp::ObjectsToString => {
            let obj = pop!();
            let s = format_concat_value(StringConcatArg::Ref, &obj, arena, host)?;
            push_str_bounded!(s);
        }
        PureJdkOp::ObjectsToStringDefault => {
            let default_val = pop!();
            let obj = pop!();
            if matches!(obj, WideValue::Ref(0)) {
                push!(default_val);
            } else {
                let s = format_concat_value(StringConcatArg::Ref, &obj, arena, host)?;
                push_str_bounded!(s);
            }
        }
        PureJdkOp::ObjectEquals => {
            let other = pop!();
            let recv = pop!();
            if matches!(recv, WideValue::Ref(0)) {
                return Err(VmError::TypeMismatch("Object.equals on null receiver"));
            }
            push!(WideValue::Int(i32::from(wide_values_equal(
                &recv, &other, arena
            ))));
        }
        PureJdkOp::ObjectHashCode => {
            let recv = pop!();
            if matches!(recv, WideValue::Ref(0)) {
                return Err(VmError::TypeMismatch("Object.hashCode on null receiver"));
            }
            push!(WideValue::Int(wide_value_hash(&recv, arena)));
        }
        PureJdkOp::ObjectToString => {
            let recv = pop!();
            if matches!(recv, WideValue::Ref(0)) {
                return Err(VmError::TypeMismatch("Object.toString on null receiver"));
            }
            let s = format_concat_value(StringConcatArg::Ref, &recv, arena, host)?;
            push_str_bounded!(s);
        }
        PureJdkOp::BoxBoolean => {
            let v = i32::from(pop_int!() != 0);
            let h = arena.alloc_boxed("java/lang/Boolean", WideValue::Int(v))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UnboxBoolean => {
            let h = pop_ref_handle!("Boolean.booleanValue on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Boxed {
                    class: "java/lang/Boolean",
                    value: WideValue::Int(v),
                }) => push!(WideValue::Int(i32::from(*v != 0))),
                _ => return Err(VmError::TypeMismatch("Boolean.booleanValue wrong type")),
            }
        }
        PureJdkOp::BooleanParseBoolean => {
            let s = match pop!() {
                WideValue::Str(s) => s.eq_ignore_ascii_case("true"),
                WideValue::Ref(0) => false,
                _ => return Err(VmError::TypeMismatch("Boolean.parseBoolean non-string")),
            };
            push!(WideValue::Int(i32::from(s)));
        }
        PureJdkOp::BoxByte => {
            let v = i32::from(pop_int!() as i8);
            let h = arena.alloc_boxed("java/lang/Byte", WideValue::Int(v))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UnboxByte => {
            let h = pop_ref_handle!("Byte.byteValue on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Boxed {
                    class: "java/lang/Byte",
                    value: WideValue::Int(v),
                }) => push!(WideValue::Int(*v)),
                _ => return Err(VmError::TypeMismatch("Byte.byteValue wrong type")),
            }
        }
        PureJdkOp::BoxShort => {
            let v = i32::from(pop_int!() as i16);
            let h = arena.alloc_boxed("java/lang/Short", WideValue::Int(v))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UnboxShort => {
            let h = pop_ref_handle!("Short.shortValue on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Boxed {
                    class: "java/lang/Short",
                    value: WideValue::Int(v),
                }) => push!(WideValue::Int(*v)),
                _ => return Err(VmError::TypeMismatch("Short.shortValue wrong type")),
            }
        }
        PureJdkOp::BoxChar => {
            let v = i32::from(pop_int!() as u16);
            let h = arena.alloc_boxed("java/lang/Character", WideValue::Int(v))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UnboxChar => {
            let h = pop_ref_handle!("Character.charValue on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Boxed {
                    class: "java/lang/Character",
                    value: WideValue::Int(v),
                }) => push!(WideValue::Int(*v)),
                _ => return Err(VmError::TypeMismatch("Character.charValue wrong type")),
            }
        }
        PureJdkOp::BoxInt => {
            let v = pop_int!();
            let h = arena.alloc_boxed("java/lang/Integer", WideValue::Int(v))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UnboxInt => {
            let h = pop_ref_handle!("Integer.intValue on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Boxed {
                    class: "java/lang/Integer",
                    value: WideValue::Int(v),
                }) => push!(WideValue::Int(*v)),
                _ => return Err(VmError::TypeMismatch("Integer.intValue wrong type")),
            }
        }
        PureJdkOp::BoxLong => {
            let v = pop_long!();
            let h = arena.alloc_boxed("java/lang/Long", WideValue::Long(v))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UnboxLong => {
            let h = pop_ref_handle!("Long.longValue on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Boxed {
                    class: "java/lang/Long",
                    value: WideValue::Long(v),
                }) => push!(WideValue::Long(*v)),
                _ => return Err(VmError::TypeMismatch("Long.longValue wrong type")),
            }
        }
        PureJdkOp::BoxFloat => {
            let v = pop_float!();
            let h = arena.alloc_boxed("java/lang/Float", WideValue::Float(v))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UnboxFloat => {
            let h = pop_ref_handle!("Float.floatValue on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Boxed {
                    class: "java/lang/Float",
                    value: WideValue::Float(v),
                }) => push!(WideValue::Float(*v)),
                _ => return Err(VmError::TypeMismatch("Float.floatValue wrong type")),
            }
        }
        PureJdkOp::BoxDouble => {
            let v = pop_double!();
            let h = arena.alloc_boxed("java/lang/Double", WideValue::Double(v))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UnboxDouble => {
            let h = pop_ref_handle!("Double.doubleValue on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Boxed {
                    class: "java/lang/Double",
                    value: WideValue::Double(v),
                }) => push!(WideValue::Double(*v)),
                _ => return Err(VmError::TypeMismatch("Double.doubleValue wrong type")),
            }
        }
        PureJdkOp::IntCompare => {
            let b = pop_int!();
            let a = pop_int!();
            push!(WideValue::Int(match a.cmp(&b) {
                Ordering::Less => -1,
                Ordering::Equal => 0,
                Ordering::Greater => 1,
            }));
        }
        PureJdkOp::LongCompare => {
            let b = pop_long!();
            let a = pop_long!();
            push!(WideValue::Int(match a.cmp(&b) {
                Ordering::Less => -1,
                Ordering::Equal => 0,
                Ordering::Greater => 1,
            }));
        }
        PureJdkOp::FloatCompare => {
            let b = pop_float!();
            let a = pop_float!();
            push!(WideValue::Int(match a.total_cmp(&b) {
                Ordering::Less => -1,
                Ordering::Equal => 0,
                Ordering::Greater => 1,
            }));
        }
        PureJdkOp::DoubleCompare => {
            let b = pop_double!();
            let a = pop_double!();
            push!(WideValue::Int(match a.total_cmp(&b) {
                Ordering::Less => -1,
                Ordering::Equal => 0,
                Ordering::Greater => 1,
            }));
        }
        PureJdkOp::IntParseInt => {
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("Integer.parseInt requires String"));
            };
            let parsed = s
                .parse::<i32>()
                .map_err(|_| VmError::TypeMismatch("Integer.parseInt bad format"))?;
            push!(WideValue::Int(parsed));
        }
        PureJdkOp::IntToString => {
            let v = pop_int!();
            push!(WideValue::Str(v.to_string()));
        }
        PureJdkOp::LongParseLong => {
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("Long.parseLong requires String"));
            };
            let parsed = s
                .parse::<i64>()
                .map_err(|_| VmError::TypeMismatch("Long.parseLong bad format"))?;
            push!(WideValue::Long(parsed));
        }
        PureJdkOp::LongToString => {
            let v = pop_long!();
            push!(WideValue::Str(v.to_string()));
        }
        PureJdkOp::FloatParseFloat => {
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("Float.parseFloat requires String"));
            };
            let parsed = s
                .trim()
                .parse::<f32>()
                .map_err(|_| VmError::TypeMismatch("Float.parseFloat bad format"))?;
            push!(WideValue::Float(parsed));
        }
        PureJdkOp::DoubleParseDouble => {
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("Double.parseDouble requires String"));
            };
            let parsed = s
                .trim()
                .parse::<f64>()
                .map_err(|_| VmError::TypeMismatch("Double.parseDouble bad format"))?;
            push!(WideValue::Double(parsed));
        }
        PureJdkOp::FloatIsNaN => {
            let v = pop_float!();
            push!(WideValue::Int(i32::from(v.is_nan())));
        }
        PureJdkOp::FloatIsFinite => {
            let v = pop_float!();
            push!(WideValue::Int(i32::from(v.is_finite())));
        }
        PureJdkOp::DoubleIsNaN => {
            let v = pop_double!();
            push!(WideValue::Int(i32::from(v.is_nan())));
        }
        PureJdkOp::DoubleIsFinite => {
            let v = pop_double!();
            push!(WideValue::Int(i32::from(v.is_finite())));
        }
        PureJdkOp::StringLength => {
            let recv = pop!();
            let s = extract_char_sequence(&recv, arena)?;
            push!(WideValue::Int(s.encode_utf16().count() as i32));
        }
        PureJdkOp::StringIsEmpty => {
            let recv = pop!();
            let s = extract_char_sequence(&recv, arena)?;
            push!(WideValue::Int(i32::from(s.is_empty())));
        }
        PureJdkOp::StringEquals => {
            let other = pop!();
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.equals on non-string"));
            };
            let eq = matches!(other, WideValue::Str(ref o) if o == &s);
            push!(WideValue::Int(i32::from(eq)));
        }
        PureJdkOp::StringEqualsIgnoreCase => {
            let other = pop!();
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.equalsIgnoreCase on non-string"));
            };
            let eq = matches!(other, WideValue::Str(ref o) if s.eq_ignore_ascii_case(o));
            push!(WideValue::Int(i32::from(eq)));
        }
        PureJdkOp::StringStartsWith => {
            let WideValue::Str(prefix) = pop!() else {
                return Err(VmError::TypeMismatch("String.startsWith non-string arg"));
            };
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.startsWith on non-string"));
            };
            push!(WideValue::Int(i32::from(s.starts_with(&prefix))));
        }
        PureJdkOp::StringEndsWith => {
            let WideValue::Str(suffix) = pop!() else {
                return Err(VmError::TypeMismatch("String.endsWith non-string arg"));
            };
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.endsWith on non-string"));
            };
            push!(WideValue::Int(i32::from(s.ends_with(&suffix))));
        }
        PureJdkOp::StringContains => {
            let needle_val = pop!();
            let needle = extract_char_sequence(&needle_val, arena)?;
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.contains on non-string"));
            };
            push!(WideValue::Int(i32::from(s.contains(&needle))));
        }
        PureJdkOp::StringConcat => {
            let WideValue::Str(rhs) = pop!() else {
                return Err(VmError::TypeMismatch("String.concat non-string arg"));
            };
            let WideValue::Str(mut lhs) = pop!() else {
                return Err(VmError::TypeMismatch("String.concat on non-string"));
            };
            if lhs.len().saturating_add(rhs.len()) > MAX_STRING_LEN {
                return Err(VmError::StringTooLong {
                    len: lhs.len().saturating_add(rhs.len()),
                    max: MAX_STRING_LEN,
                });
            }
            lhs.push_str(&rhs);
            push!(WideValue::Str(lhs));
        }
        PureJdkOp::StringValueOf(kind) => {
            let val = pop!();
            let s = format_concat_value(kind, &val, arena, host)?;
            push_str_bounded!(s);
        }
        PureJdkOp::StringToLowerCase => {
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.toLowerCase on non-string"));
            };
            push_str_bounded!(s.to_lowercase());
        }
        PureJdkOp::StringToUpperCase => {
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.toUpperCase on non-string"));
            };
            push_str_bounded!(s.to_uppercase());
        }
        PureJdkOp::StringTrim => {
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.trim on non-string"));
            };
            let trimmed = s.trim_matches(|c: char| (c as u32) <= 0x20).to_string();
            push!(WideValue::Str(trimmed));
        }
        PureJdkOp::StringStrip => {
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.strip on non-string"));
            };
            push!(WideValue::Str(s.trim().to_string()));
        }
        PureJdkOp::StringSubstring1 => {
            let begin = pop_int!();
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.substring on non-string"));
            };
            let units: Vec<u16> = s.encode_utf16().collect();
            if begin < 0 || (begin as usize) > units.len() {
                return Err(VmError::TypeMismatch("String.substring index out of bounds"));
            }
            let out = String::from_utf16_lossy(&units[begin as usize..]);
            push!(WideValue::Str(out));
        }
        PureJdkOp::StringSubstring2 => {
            let end = pop_int!();
            let begin = pop_int!();
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.substring on non-string"));
            };
            let units: Vec<u16> = s.encode_utf16().collect();
            if begin < 0 || end < begin || (end as usize) > units.len() {
                return Err(VmError::TypeMismatch("String.substring index out of bounds"));
            }
            let out = String::from_utf16_lossy(&units[begin as usize..end as usize]);
            push!(WideValue::Str(out));
        }
        PureJdkOp::StringCharAt => {
            let idx = pop_int!();
            let recv = pop!();
            let s = extract_char_sequence(&recv, arena)?;
            let units: Vec<u16> = s.encode_utf16().collect();
            if idx < 0 || (idx as usize) >= units.len() {
                return Err(VmError::TypeMismatch("String.charAt index out of bounds"));
            }
            push!(WideValue::Int(i32::from(units[idx as usize])));
        }
        PureJdkOp::StringIndexOfChar => {
            let ch = pop_int!();
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.indexOf on non-string"));
            };
            let pos = if (0..=0xFFFF).contains(&ch) {
                s.encode_utf16()
                    .position(|u| u == ch as u16)
                    .map_or(-1, |i| i as i32)
            } else {
                -1
            };
            push!(WideValue::Int(pos));
        }
        PureJdkOp::StringIndexOfStr => {
            let WideValue::Str(needle) = pop!() else {
                return Err(VmError::TypeMismatch("String.indexOf non-string arg"));
            };
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.indexOf on non-string"));
            };
            let pos = s
                .find(&needle)
                .map_or(-1, |byte_idx| s[..byte_idx].encode_utf16().count() as i32);
            push!(WideValue::Int(pos));
        }
        PureJdkOp::StringLastIndexOfChar => {
            let ch = pop_int!();
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.lastIndexOf on non-string"));
            };
            let units: Vec<u16> = s.encode_utf16().collect();
            let pos = if (0..=0xFFFF).contains(&ch) {
                units
                    .iter()
                    .rposition(|&u| u == ch as u16)
                    .map_or(-1, |i| i as i32)
            } else {
                -1
            };
            push!(WideValue::Int(pos));
        }
        PureJdkOp::StringLastIndexOfStr => {
            let WideValue::Str(needle) = pop!() else {
                return Err(VmError::TypeMismatch("String.lastIndexOf non-string arg"));
            };
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.lastIndexOf on non-string"));
            };
            let pos = s
                .rfind(&needle)
                .map_or(-1, |byte_idx| s[..byte_idx].encode_utf16().count() as i32);
            push!(WideValue::Int(pos));
        }
        PureJdkOp::StringReplaceChar => {
            let new_c = char::from_u32((pop_int!() as u16) as u32).unwrap_or('\u{FFFD}');
            let old_c = char::from_u32((pop_int!() as u16) as u32).unwrap_or('\u{FFFD}');
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.replace on non-string"));
            };
            let out: String = s.chars().map(|c| if c == old_c { new_c } else { c }).collect();
            push_str_bounded!(out);
        }
        PureJdkOp::StringReplaceSeq => {
            let repl_v = pop!();
            let target_v = pop!();
            let repl = extract_char_sequence(&repl_v, arena)?;
            let target = extract_char_sequence(&target_v, arena)?;
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.replace on non-string"));
            };
            let out = s.replace(&target, &repl);
            push_str_bounded!(out);
        }
        PureJdkOp::StringCompareTo => {
            let WideValue::Str(other) = pop!() else {
                return Err(VmError::TypeMismatch("String.compareTo non-string arg"));
            };
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.compareTo on non-string"));
            };
            let mut a = s.encode_utf16();
            let mut b = other.encode_utf16();
            let mut res = 0i32;
            loop {
                match (a.next(), b.next()) {
                    (Some(x), Some(y)) if x != y => {
                        res = i32::from(x) - i32::from(y);
                        break;
                    }
                    (Some(_), Some(_)) => {}
                    (Some(_), None) => {
                        res = 1;
                        break;
                    }
                    (None, Some(_)) => {
                        res = -1;
                        break;
                    }
                    (None, None) => break,
                }
            }
            push!(WideValue::Int(res));
        }
        PureJdkOp::StringHashCode => {
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.hashCode on non-string"));
            };
            push!(WideValue::Int(java_string_hash(&s)));
        }
        PureJdkOp::StringToString => {
            let recv = pop!();
            let s = extract_char_sequence(&recv, arena)?;
            push_str_bounded!(s);
        }
        // --- Bounded hook-local Collections / List / Set / Map / Iterator ---
        PureJdkOp::CollectionAdd => {
            let elem = pop!();
            let h = pop_ref_handle!("Collection.add on null/non-ref");
            let is_set_dup = matches!(
                arena.get(h),
                Some(ArenaPayload::Set { items, .. })
                    if items.iter().any(|x| wide_values_equal(x, &elem, arena))
            );
            match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    if items.len() >= MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::ArenaExhausted("arena list element cap"));
                    }
                    items.push(elem);
                    push!(WideValue::Int(1));
                }
                Some(ArenaPayload::Set { items, .. }) => {
                    if is_set_dup {
                        push!(WideValue::Int(0));
                    } else {
                        if items.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("arena set element cap"));
                        }
                        items.push(elem);
                        push!(WideValue::Int(1));
                    }
                }
                _ => return Err(VmError::TypeMismatch("Collection.add on non-collection")),
            }
        }
        PureJdkOp::ListAddAt => {
            let elem = pop!();
            let idx = pop_int!();
            let h = pop_ref_handle!("List.add(int,Object) on null/non-ref");
            match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    if idx < 0 || (idx as usize) > items.len() {
                        return Err(VmError::TypeMismatch("List.add index out of bounds"));
                    }
                    if items.len() >= MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::ArenaExhausted("arena list element cap"));
                    }
                    items.insert(idx as usize, elem);
                }
                _ => return Err(VmError::TypeMismatch("List.add(int,Object) on non-list")),
            }
        }
        PureJdkOp::CollectionAddAll => {
            let src = pop!();
            let h = pop_ref_handle!("Collection.addAll on null/non-ref");
            let to_add = extract_collection_items(&src, arena)?;
            if to_add.is_empty() {
                push!(WideValue::Int(0));
            } else if matches!(arena.get(h), Some(ArenaPayload::List { .. })) {
                if let Some(ArenaPayload::List { items, .. }) = arena.get_mut(h) {
                    if items.len().saturating_add(to_add.len()) > MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::ArenaExhausted("arena list element cap"));
                    }
                    items.extend(to_add);
                }
                push!(WideValue::Int(1));
            } else if matches!(arena.get(h), Some(ArenaPayload::Set { .. })) {
                let mut cur = match arena.get(h) {
                    Some(ArenaPayload::Set { items, .. }) => items.clone(),
                    _ => Vec::new(),
                };
                let mut changed = false;
                for elem in to_add {
                    if !cur.iter().any(|x| wide_values_equal(x, &elem, arena)) {
                        if cur.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("arena set element cap"));
                        }
                        cur.push(elem);
                        changed = true;
                    }
                }
                if let Some(ArenaPayload::Set { items, .. }) = arena.get_mut(h) {
                    *items = cur;
                }
                push!(WideValue::Int(i32::from(changed)));
            } else {
                return Err(VmError::TypeMismatch("Collection.addAll on non-collection"));
            }
        }
        PureJdkOp::ListGet => {
            let idx = pop_int!();
            let h = pop_ref_handle!("List.get on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    if idx < 0 || (idx as usize) >= items.len() {
                        return Err(VmError::TypeMismatch("List.get index out of bounds"));
                    }
                    push!(items[idx as usize].clone());
                }
                _ => return Err(VmError::TypeMismatch("List.get on non-list")),
            }
        }
        PureJdkOp::ListSet => {
            let elem = pop!();
            let idx = pop_int!();
            let h = pop_ref_handle!("List.set on null/non-ref");
            match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    if idx < 0 || (idx as usize) >= items.len() {
                        return Err(VmError::TypeMismatch("List.set index out of bounds"));
                    }
                    let old = std::mem::replace(&mut items[idx as usize], elem);
                    push!(old);
                }
                _ => return Err(VmError::TypeMismatch("List.set on non-list")),
            }
        }
        PureJdkOp::ListRemoveIndex => {
            let idx = pop_int!();
            let h = pop_ref_handle!("List.remove(int) on null/non-ref");
            match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    if idx < 0 || (idx as usize) >= items.len() {
                        return Err(VmError::TypeMismatch("List.remove index out of bounds"));
                    }
                    let old = items.remove(idx as usize);
                    push!(old);
                }
                _ => return Err(VmError::TypeMismatch("List.remove(int) on non-list")),
            }
        }
        PureJdkOp::CollectionRemoveObj => {
            let target = pop!();
            let h = pop_ref_handle!("Collection.remove(Object) on null/non-ref");
            let found_idx = match arena.get(h) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    items.iter().position(|x| wide_values_equal(x, &target, arena))
                }
                _ => {
                    return Err(VmError::TypeMismatch(
                        "Collection.remove(Object) on non-collection",
                    ))
                }
            };
            if let Some(i) = found_idx {
                if let Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) =
                    arena.get_mut(h)
                {
                    items.remove(i);
                }
                push!(WideValue::Int(1));
            } else {
                push!(WideValue::Int(0));
            }
        }
        PureJdkOp::CollectionSize => {
            let h = pop_ref_handle!("Collection/Map.size on null/non-ref");
            let len = match arena.get(h) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    items.len()
                }
                Some(ArenaPayload::Map { entries, .. }) => entries.len(),
                _ => return Err(VmError::TypeMismatch("size() on non-collection/map")),
            };
            push!(WideValue::Int(len as i32));
        }
        PureJdkOp::CollectionIsEmpty => {
            let h = pop_ref_handle!("Collection/Map.isEmpty on null/non-ref");
            let empty = match arena.get(h) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    items.is_empty()
                }
                Some(ArenaPayload::Map { entries, .. }) => entries.is_empty(),
                _ => return Err(VmError::TypeMismatch("isEmpty() on non-collection/map")),
            };
            push!(WideValue::Int(i32::from(empty)));
        }
        PureJdkOp::CollectionContains => {
            let target = pop!();
            let h = pop_ref_handle!("Collection.contains on null/non-ref");
            let found = match arena.get(h) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    items.iter().any(|x| wide_values_equal(x, &target, arena))
                }
                _ => return Err(VmError::TypeMismatch("Collection.contains on non-collection")),
            };
            push!(WideValue::Int(i32::from(found)));
        }
        PureJdkOp::ListIndexOf => {
            let target = pop!();
            let h = pop_ref_handle!("List.indexOf on null/non-ref");
            let pos = match arena.get(h) {
                Some(ArenaPayload::List { items, .. }) => items
                    .iter()
                    .position(|x| wide_values_equal(x, &target, arena))
                    .map_or(-1, |i| i as i32),
                _ => return Err(VmError::TypeMismatch("List.indexOf on non-list")),
            };
            push!(WideValue::Int(pos));
        }
        PureJdkOp::ListLastIndexOf => {
            let target = pop!();
            let h = pop_ref_handle!("List.lastIndexOf on null/non-ref");
            let pos = match arena.get(h) {
                Some(ArenaPayload::List { items, .. }) => items
                    .iter()
                    .rposition(|x| wide_values_equal(x, &target, arena))
                    .map_or(-1, |i| i as i32),
                _ => return Err(VmError::TypeMismatch("List.lastIndexOf on non-list")),
            };
            push!(WideValue::Int(pos));
        }
        PureJdkOp::CollectionClear => {
            let h = pop_ref_handle!("Collection/Map.clear on null/non-ref");
            match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    items.clear();
                }
                Some(ArenaPayload::Map { entries, .. }) => entries.clear(),
                _ => return Err(VmError::TypeMismatch("clear() on non-collection/map")),
            }
        }
        PureJdkOp::IterableIterator => {
            let h = pop_ref_handle!("Iterable.iterator on null/non-ref");
            let items = match arena.get(h) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    items.clone()
                }
                _ => return Err(VmError::TypeMismatch("Iterable.iterator on non-iterable")),
            };
            let iter_h = arena.alloc_iterator(items, Some(h))?;
            push!(WideValue::Ref(iter_h));
        }
        PureJdkOp::CollectionToArray => {
            let h = pop_ref_handle!("Collection.toArray on null/non-ref");
            let items = match arena.get(h) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    items.clone()
                }
                _ => return Err(VmError::TypeMismatch("Collection.toArray on non-collection")),
            };
            let arr_h = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Ref,
                element_class: Some("java/lang/Object".to_string()),
                elements: items,
            })?;
            push!(WideValue::Ref(arr_h));
        }
        PureJdkOp::CollectionToArrayTyped => {
            let dest_h = pop_ref_handle!("Collection.toArray(T[]) dest array null");
            let h = pop_ref_handle!("Collection.toArray(T[]) receiver null");
            let items = match arena.get(h) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    items.clone()
                }
                _ => return Err(VmError::TypeMismatch("Collection.toArray on non-collection")),
            };
            let (dest_len, elem_cls) = match arena.get(dest_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    element_class,
                    elements,
                }) => (elements.len(), element_class.clone()),
                _ => return Err(VmError::TypeMismatch("Collection.toArray(T[]) non-ref array")),
            };
            if dest_len >= items.len() {
                if let Some(ArenaPayload::Array { elements, .. }) = arena.get_mut(dest_h) {
                    for (i, item) in items.iter().enumerate() {
                        elements[i] = item.clone();
                    }
                    if dest_len > items.len() {
                        elements[items.len()] = WideValue::Ref(0);
                    }
                }
                push!(WideValue::Ref(dest_h));
            } else {
                let arr_h = arena.alloc(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    element_class: elem_cls,
                    elements: items,
                })?;
                push!(WideValue::Ref(arr_h));
            }
        }
        PureJdkOp::ListSubList => {
            let to = pop_int!();
            let from = pop_int!();
            let h = pop_ref_handle!("List.subList on null/non-ref");
            let slice = match arena.get(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    if from < 0 || to < from || (to as usize) > items.len() {
                        return Err(VmError::TypeMismatch("List.subList index out of bounds"));
                    }
                    items[from as usize..to as usize].to_vec()
                }
                _ => return Err(VmError::TypeMismatch("List.subList on non-list")),
            };
            let list_h = arena.alloc_list("java/util/ArrayList", slice)?;
            push!(WideValue::Ref(list_h));
        }
        PureJdkOp::ListOf(n) => {
            let mut items = Vec::with_capacity(usize::from(n));
            for _ in 0..n {
                let v = pop!();
                if matches!(v, WideValue::Ref(0)) {
                    return Err(VmError::TypeMismatch("List.of rejects null elements"));
                }
                items.push(v);
            }
            items.reverse();
            let list_h = arena.alloc_list("java/util/ArrayList", items)?;
            push!(WideValue::Ref(list_h));
        }
        PureJdkOp::ListOfArray => {
            let arr_h = pop_ref_handle!("List.of(Object[]) null array");
            let items = match arena.get(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    elements,
                    ..
                }) => {
                    if elements.iter().any(|v| matches!(v, WideValue::Ref(0))) {
                        return Err(VmError::TypeMismatch("List.of rejects null elements"));
                    }
                    elements.clone()
                }
                _ => return Err(VmError::TypeMismatch("List.of(Object[]) expects ref array")),
            };
            let list_h = arena.alloc_list("java/util/ArrayList", items)?;
            push!(WideValue::Ref(list_h));
        }
        PureJdkOp::ListCopyOf => {
            let src = pop!();
            let items = extract_collection_items(&src, arena)?;
            if items.iter().any(|v| matches!(v, WideValue::Ref(0))) {
                return Err(VmError::TypeMismatch("List.copyOf rejects null elements"));
            }
            let list_h = arena.alloc_list("java/util/ArrayList", items)?;
            push!(WideValue::Ref(list_h));
        }
        PureJdkOp::IteratorHasNext => {
            let h = pop_ref_handle!("Iterator.hasNext on null/non-ref");
            let has_next = match arena.get(h) {
                Some(ArenaPayload::Iterator { items, index, .. }) => *index < items.len(),
                _ => return Err(VmError::TypeMismatch("Iterator.hasNext on non-iterator")),
            };
            push!(WideValue::Int(i32::from(has_next)));
        }
        PureJdkOp::IteratorNext => {
            let h = pop_ref_handle!("Iterator.next on null/non-ref");
            let next_val = match arena.get_mut(h) {
                Some(ArenaPayload::Iterator {
                    items,
                    index,
                    last_removed,
                    ..
                }) => {
                    if *index >= items.len() {
                        return Err(VmError::TypeMismatch("Iterator.next exhausted"));
                    }
                    let val = items[*index].clone();
                    *index += 1;
                    *last_removed = false;
                    val
                }
                _ => return Err(VmError::TypeMismatch("Iterator.next on non-iterator")),
            };
            push!(next_val);
        }
        PureJdkOp::IteratorRemove => {
            let h = pop_ref_handle!("Iterator.remove on null/non-ref");
            let removed_info = match arena.get_mut(h) {
                Some(ArenaPayload::Iterator {
                    items,
                    index,
                    source,
                    last_removed,
                }) => {
                    if *last_removed || *index == 0 {
                        return Err(VmError::TypeMismatch("Iterator.remove illegal state"));
                    }
                    *last_removed = true;
                    (*source, items[*index - 1].clone())
                }
                _ => return Err(VmError::TypeMismatch("Iterator.remove on non-iterator")),
            };
            if let (Some(src_h), elem) = removed_info {
                let pos = match arena.get(src_h) {
                    Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                        items.iter().position(|x| wide_values_equal(x, &elem, arena))
                    }
                    _ => None,
                };
                if let Some(i) = pos {
                    if let Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) =
                        arena.get_mut(src_h)
                    {
                        items.remove(i);
                    }
                }
            }
        }
        PureJdkOp::MapPut => {
            let val = pop!();
            let key = pop!();
            let h = pop_ref_handle!("Map.put on null/non-ref");
            let existing = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => entries
                    .iter()
                    .position(|(k, _)| wide_values_equal(k, &key, arena)),
                _ => return Err(VmError::TypeMismatch("Map.put on non-map")),
            };
            match arena.get_mut(h) {
                Some(ArenaPayload::Map { entries, .. }) => {
                    if let Some(i) = existing {
                        let old = std::mem::replace(&mut entries[i].1, val);
                        push!(old);
                    } else {
                        if entries.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("arena map entry cap"));
                        }
                        entries.push((key, val));
                        push!(WideValue::Ref(0));
                    }
                }
                _ => return Err(VmError::TypeMismatch("Map.put on non-map")),
            }
        }
        PureJdkOp::MapPutIfAbsent => {
            let val = pop!();
            let key = pop!();
            let h = pop_ref_handle!("Map.putIfAbsent on null/non-ref");
            let existing = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => entries
                    .iter()
                    .position(|(k, _)| wide_values_equal(k, &key, arena)),
                _ => return Err(VmError::TypeMismatch("Map.putIfAbsent on non-map")),
            };
            match arena.get_mut(h) {
                Some(ArenaPayload::Map { entries, .. }) => {
                    if let Some(i) = existing {
                        if matches!(entries[i].1, WideValue::Ref(0)) {
                            entries[i].1 = val;
                            push!(WideValue::Ref(0));
                        } else {
                            push!(entries[i].1.clone());
                        }
                    } else {
                        if entries.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("arena map entry cap"));
                        }
                        entries.push((key, val));
                        push!(WideValue::Ref(0));
                    }
                }
                _ => return Err(VmError::TypeMismatch("Map.putIfAbsent on non-map")),
            }
        }
        PureJdkOp::MapPutAll => {
            let src = pop!();
            let h = pop_ref_handle!("Map.putAll on null/non-ref");
            let incoming = extract_map_entries(&src, arena)?;
            let mut cur = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => entries.clone(),
                _ => return Err(VmError::TypeMismatch("Map.putAll on non-map")),
            };
            for (k, v) in incoming {
                if let Some(i) = cur.iter().position(|(ek, _)| wide_values_equal(ek, &k, arena)) {
                    cur[i].1 = v;
                } else {
                    if cur.len() >= MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::ArenaExhausted("arena map entry cap"));
                    }
                    cur.push((k, v));
                }
            }
            if let Some(ArenaPayload::Map { entries, .. }) = arena.get_mut(h) {
                *entries = cur;
            }
        }
        PureJdkOp::MapGet => {
            let key = pop!();
            let h = pop_ref_handle!("Map.get on null/non-ref");
            let found = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => entries
                    .iter()
                    .find(|(k, _)| wide_values_equal(k, &key, arena))
                    .map(|(_, v)| v.clone()),
                _ => return Err(VmError::TypeMismatch("Map.get on non-map")),
            };
            push!(found.unwrap_or(WideValue::Ref(0)));
        }
        PureJdkOp::MapGetOrDefault => {
            let default_v = pop!();
            let key = pop!();
            let h = pop_ref_handle!("Map.getOrDefault on null/non-ref");
            let found = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => entries
                    .iter()
                    .find(|(k, _)| wide_values_equal(k, &key, arena))
                    .map(|(_, v)| v.clone()),
                _ => return Err(VmError::TypeMismatch("Map.getOrDefault on non-map")),
            };
            push!(found.unwrap_or(default_v));
        }
        PureJdkOp::MapRemove => {
            let key = pop!();
            let h = pop_ref_handle!("Map.remove on null/non-ref");
            let existing = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => entries
                    .iter()
                    .position(|(k, _)| wide_values_equal(k, &key, arena)),
                _ => return Err(VmError::TypeMismatch("Map.remove on non-map")),
            };
            if let Some(i) = existing {
                if let Some(ArenaPayload::Map { entries, .. }) = arena.get_mut(h) {
                    let (_, old) = entries.remove(i);
                    push!(old);
                }
            } else {
                push!(WideValue::Ref(0));
            }
        }
        PureJdkOp::MapContainsKey => {
            let key = pop!();
            let h = pop_ref_handle!("Map.containsKey on null/non-ref");
            let found = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => {
                    entries.iter().any(|(k, _)| wide_values_equal(k, &key, arena))
                }
                _ => return Err(VmError::TypeMismatch("Map.containsKey on non-map")),
            };
            push!(WideValue::Int(i32::from(found)));
        }
        PureJdkOp::MapContainsValue => {
            let val = pop!();
            let h = pop_ref_handle!("Map.containsValue on null/non-ref");
            let found = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => {
                    entries.iter().any(|(_, v)| wide_values_equal(v, &val, arena))
                }
                _ => return Err(VmError::TypeMismatch("Map.containsValue on non-map")),
            };
            push!(WideValue::Int(i32::from(found)));
        }
        PureJdkOp::MapKeySet => {
            let h = pop_ref_handle!("Map.keySet on null/non-ref");
            let keys: Vec<WideValue> = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => {
                    entries.iter().map(|(k, _)| k.clone()).collect()
                }
                _ => return Err(VmError::TypeMismatch("Map.keySet on non-map")),
            };
            let set_h = arena.alloc_set("java/util/LinkedHashSet", keys)?;
            push!(WideValue::Ref(set_h));
        }
        PureJdkOp::MapValues => {
            let h = pop_ref_handle!("Map.values on null/non-ref");
            let vals: Vec<WideValue> = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => {
                    entries.iter().map(|(_, v)| v.clone()).collect()
                }
                _ => return Err(VmError::TypeMismatch("Map.values on non-map")),
            };
            let list_h = arena.alloc_list("java/util/ArrayList", vals)?;
            push!(WideValue::Ref(list_h));
        }
        PureJdkOp::MapEntrySet => {
            let h = pop_ref_handle!("Map.entrySet on null/non-ref");
            let pairs = match arena.get(h) {
                Some(ArenaPayload::Map { entries, .. }) => entries.clone(),
                _ => return Err(VmError::TypeMismatch("Map.entrySet on non-map")),
            };
            let mut entry_handles = Vec::with_capacity(pairs.len());
            for (k, v) in pairs {
                let eh = arena.alloc_map_entry(k, v)?;
                entry_handles.push(WideValue::Ref(eh));
            }
            let set_h = arena.alloc_set("java/util/LinkedHashSet", entry_handles)?;
            push!(WideValue::Ref(set_h));
        }
        PureJdkOp::MapOfPairs(p) => {
            let mut raw = Vec::with_capacity(usize::from(p));
            for _ in 0..p {
                let v = pop!();
                let k = pop!();
                if matches!(k, WideValue::Ref(0)) || matches!(v, WideValue::Ref(0)) {
                    return Err(VmError::TypeMismatch("Map.of rejects null key/value"));
                }
                raw.push((k, v));
            }
            raw.reverse();
            let mut entries: Vec<(WideValue, WideValue)> = Vec::with_capacity(raw.len());
            for (k, v) in raw {
                if entries.iter().any(|(ek, _)| wide_values_equal(ek, &k, arena)) {
                    return Err(VmError::TypeMismatch("Map.of rejects duplicate keys"));
                }
                entries.push((k, v));
            }
            let map_h = arena.alloc_map("java/util/LinkedHashMap", entries)?;
            push!(WideValue::Ref(map_h));
        }
        PureJdkOp::MapCopyOf => {
            let src = pop!();
            let entries = extract_map_entries(&src, arena)?;
            if entries
                .iter()
                .any(|(k, v)| matches!(k, WideValue::Ref(0)) || matches!(v, WideValue::Ref(0)))
            {
                return Err(VmError::TypeMismatch("Map.copyOf rejects null key/value"));
            }
            let map_h = arena.alloc_map("java/util/LinkedHashMap", entries)?;
            push!(WideValue::Ref(map_h));
        }
        PureJdkOp::MapEntryGetKey => {
            let h = pop_ref_handle!("Map$Entry.getKey on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::MapEntry { key, .. }) => push!(key.clone()),
                _ => return Err(VmError::TypeMismatch("Map$Entry.getKey on non-entry")),
            }
        }
        PureJdkOp::MapEntryGetValue => {
            let h = pop_ref_handle!("Map$Entry.getValue on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::MapEntry { value, .. }) => push!(value.clone()),
                _ => return Err(VmError::TypeMismatch("Map$Entry.getValue on non-entry")),
            }
        }
        PureJdkOp::SetOf(n) => {
            let mut raw = Vec::with_capacity(usize::from(n));
            for _ in 0..n {
                let v = pop!();
                if matches!(v, WideValue::Ref(0)) {
                    return Err(VmError::TypeMismatch("Set.of rejects null elements"));
                }
                raw.push(v);
            }
            raw.reverse();
            let mut items: Vec<WideValue> = Vec::with_capacity(raw.len());
            for elem in raw {
                if items.iter().any(|x| wide_values_equal(x, &elem, arena)) {
                    return Err(VmError::TypeMismatch("Set.of rejects duplicate elements"));
                }
                items.push(elem);
            }
            let set_h = arena.alloc_set("java/util/LinkedHashSet", items)?;
            push!(WideValue::Ref(set_h));
        }
        PureJdkOp::SetOfArray => {
            let arr_h = pop_ref_handle!("Set.of(Object[]) null array");
            let elems = match arena.get(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    elements,
                    ..
                }) => elements.clone(),
                _ => return Err(VmError::TypeMismatch("Set.of(Object[]) expects ref array")),
            };
            let mut items: Vec<WideValue> = Vec::with_capacity(elems.len());
            for elem in elems {
                if matches!(elem, WideValue::Ref(0)) {
                    return Err(VmError::TypeMismatch("Set.of rejects null elements"));
                }
                if items.iter().any(|x| wide_values_equal(x, &elem, arena)) {
                    return Err(VmError::TypeMismatch("Set.of rejects duplicate elements"));
                }
                items.push(elem);
            }
            let set_h = arena.alloc_set("java/util/LinkedHashSet", items)?;
            push!(WideValue::Ref(set_h));
        }
        PureJdkOp::SetCopyOf => {
            let src = pop!();
            let elems = extract_collection_items(&src, arena)?;
            let mut items: Vec<WideValue> = Vec::with_capacity(elems.len());
            for elem in elems {
                if matches!(elem, WideValue::Ref(0)) {
                    return Err(VmError::TypeMismatch("Set.copyOf rejects null elements"));
                }
                if !items.iter().any(|x| wide_values_equal(x, &elem, arena)) {
                    items.push(elem);
                }
            }
            let set_h = arena.alloc_set("java/util/LinkedHashSet", items)?;
            push!(WideValue::Ref(set_h));
        }
        PureJdkOp::CollectionsEmptyList => {
            let h = arena.alloc_list("java/util/ArrayList", Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectionsEmptySet => {
            let h = arena.alloc_set("java/util/HashSet", Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectionsEmptyMap => {
            let h = arena.alloc_map("java/util/HashMap", Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectionsSingletonList => {
            let elem = pop!();
            let h = arena.alloc_list("java/util/ArrayList", vec![elem])?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectionsSingleton => {
            let elem = pop!();
            let h = arena.alloc_set("java/util/HashSet", vec![elem])?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectionsSingletonMap => {
            let val = pop!();
            let key = pop!();
            let h = arena.alloc_map("java/util/HashMap", vec![(key, val)])?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectionsUnmodifiableCopy => {
            let h = pop_ref_handle!("Collections.unmodifiable* null");
            let cloned = match arena.get(h) {
                Some(ArenaPayload::List { items, .. }) => {
                    arena.alloc_list("java/util/ArrayList", items.clone())?
                }
                Some(ArenaPayload::Set { items, .. }) => {
                    arena.alloc_set("java/util/LinkedHashSet", items.clone())?
                }
                Some(ArenaPayload::Map { entries, .. }) => {
                    arena.alloc_map("java/util/LinkedHashMap", entries.clone())?
                }
                _ => {
                    return Err(VmError::TypeMismatch(
                        "Collections.unmodifiable* expects collection/map",
                    ))
                }
            };
            push!(WideValue::Ref(cloned));
        }
        PureJdkOp::CollectionsReverse => {
            let h = pop_ref_handle!("Collections.reverse null");
            match arena.get_mut(h) {
                Some(ArenaPayload::List { items, .. }) => items.reverse(),
                _ => return Err(VmError::TypeMismatch("Collections.reverse expects List")),
            }
        }
        PureJdkOp::ArraysAsList => {
            let arr_h = pop_ref_handle!("Arrays.asList null");
            let items = match arena.get(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    elements,
                    ..
                }) => elements.clone(),
                _ => return Err(VmError::TypeMismatch("Arrays.asList expects ref array")),
            };
            let list_h = arena.alloc_list("java/util/ArrayList", items)?;
            push!(WideValue::Ref(list_h));
        }
        PureJdkOp::ArraysCopyOfRef => {
            let new_len = pop_int!();
            if new_len < 0 {
                return Err(VmError::TypeMismatch("Arrays.copyOf negative length"));
            }
            let new_len = new_len as usize;
            if new_len > MAX_ARENA_ARRAY_LEN {
                return Err(VmError::ArenaExhausted("array element cap"));
            }
            let arr_h = pop_ref_handle!("Arrays.copyOf null");
            let (elem_cls, mut elems) = match arena.get(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    element_class,
                    elements,
                }) => (element_class.clone(), elements.clone()),
                _ => return Err(VmError::TypeMismatch("Arrays.copyOf expects ref array")),
            };
            elems.resize(new_len, WideValue::Ref(0));
            let out_h = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Ref,
                element_class: elem_cls,
                elements: elems,
            })?;
            push!(WideValue::Ref(out_h));
        }
        PureJdkOp::ArraysCopyOfInt => {
            let new_len = pop_int!();
            if new_len < 0 {
                return Err(VmError::TypeMismatch("Arrays.copyOf negative length"));
            }
            let new_len = new_len as usize;
            if new_len > MAX_ARENA_ARRAY_LEN {
                return Err(VmError::ArenaExhausted("array element cap"));
            }
            let arr_h = pop_ref_handle!("Arrays.copyOf null");
            let mut elems = match arena.get(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Int,
                    elements,
                    ..
                }) => elements.clone(),
                _ => return Err(VmError::TypeMismatch("Arrays.copyOf expects int array")),
            };
            elems.resize(new_len, WideValue::Int(0));
            let out_h = arena.alloc(ArenaPayload::Array {
                kind: ArrayKind::Int,
                element_class: None,
                elements: elems,
            })?;
            push!(WideValue::Ref(out_h));
        }
        PureJdkOp::ArraysEqualsInt | PureJdkOp::ArraysEqualsObj => {
            let b = pop!();
            let a = pop!();
            let eq = match (&a, &b) {
                (WideValue::Ref(0), WideValue::Ref(0)) => true,
                (WideValue::Ref(ha), WideValue::Ref(hb)) if ha == hb => true,
                (WideValue::Ref(ha), WideValue::Ref(hb)) if *ha != 0 && *hb != 0 => {
                    match (arena.get(*ha), arena.get(*hb)) {
                        (
                            Some(ArenaPayload::Array { elements: ea, .. }),
                            Some(ArenaPayload::Array { elements: eb, .. }),
                        ) => {
                            ea.len() == eb.len()
                                && ea
                                    .iter()
                                    .zip(eb.iter())
                                    .all(|(x, y)| wide_values_equal(x, y, arena))
                        }
                        _ => false,
                    }
                }
                _ => false,
            };
            push!(WideValue::Int(i32::from(eq)));
        }
        PureJdkOp::ArraysFillInt => {
            let val = pop_int!();
            let arr_h = pop_ref_handle!("Arrays.fill null");
            match arena.get_mut(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Int,
                    elements,
                    ..
                }) => elements.fill(WideValue::Int(val)),
                _ => return Err(VmError::TypeMismatch("Arrays.fill expects int array")),
            }
        }
        PureJdkOp::ArraysFillObj => {
            let val = pop!();
            let arr_h = pop_ref_handle!("Arrays.fill null");
            match arena.get_mut(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    elements,
                    ..
                }) => elements.fill(val),
                _ => return Err(VmError::TypeMismatch("Arrays.fill expects ref array")),
            }
        }
        // --- Bounded hook-local StringBuilder ---
        PureJdkOp::StringBuilderAppend(kind) => {
            let arg = pop!();
            let h = pop_ref_handle!("StringBuilder.append on null/non-ref");
            let piece = format_concat_value(kind, &arg, arena, host)?;
            match arena.get_mut(h) {
                Some(ArenaPayload::StringBuilder { buf }) => {
                    if buf.len().saturating_add(piece.len()) > MAX_STRING_LEN {
                        return Err(VmError::StringTooLong {
                            len: buf.len().saturating_add(piece.len()),
                            max: MAX_STRING_LEN,
                        });
                    }
                    buf.push_str(&piece);
                }
                _ => return Err(VmError::TypeMismatch("StringBuilder.append on non-builder")),
            }
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StringBuilderToString => {
            let h = pop_ref_handle!("StringBuilder.toString on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::StringBuilder { buf }) => push!(WideValue::Str(buf.clone())),
                _ => return Err(VmError::TypeMismatch("StringBuilder.toString on non-builder")),
            }
        }
        PureJdkOp::StringBuilderLength => {
            let h = pop_ref_handle!("StringBuilder.length on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::StringBuilder { buf }) => {
                    push!(WideValue::Int(buf.encode_utf16().count() as i32));
                }
                _ => return Err(VmError::TypeMismatch("StringBuilder.length on non-builder")),
            }
        }
        PureJdkOp::StringBuilderIsEmpty => {
            let h = pop_ref_handle!("StringBuilder.isEmpty on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::StringBuilder { buf }) => {
                    push!(WideValue::Int(i32::from(buf.is_empty())));
                }
                _ => return Err(VmError::TypeMismatch("StringBuilder.isEmpty on non-builder")),
            }
        }
        PureJdkOp::StringBuilderSetLength => {
            let new_len = pop_int!();
            let h = pop_ref_handle!("StringBuilder.setLength on null/non-ref");
            if new_len < 0 || (new_len as usize) > MAX_STRING_LEN {
                return Err(VmError::StringTooLong {
                    len: new_len.max(0) as usize,
                    max: MAX_STRING_LEN,
                });
            }
            match arena.get_mut(h) {
                Some(ArenaPayload::StringBuilder { buf }) => {
                    let mut units: Vec<u16> = buf.encode_utf16().collect();
                    units.resize(new_len as usize, 0);
                    *buf = String::from_utf16_lossy(&units);
                }
                _ => return Err(VmError::TypeMismatch("StringBuilder.setLength on non-builder")),
            }
        }
        // --- Bounded hook-local Optional ---
        PureJdkOp::OptionalEmpty => {
            let h = arena.alloc_optional(None)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::OptionalOf => {
            let val = pop!();
            if matches!(val, WideValue::Ref(0)) || !val.is_ref_kind() {
                return Err(VmError::TypeMismatch("Optional.of rejects null"));
            }
            let h = arena.alloc_optional(Some(val))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::OptionalOfNullable => {
            let val = pop!();
            let inner = if matches!(val, WideValue::Ref(0)) {
                None
            } else {
                Some(val)
            };
            let h = arena.alloc_optional(inner)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::OptionalIsPresent => {
            let h = pop_ref_handle!("Optional.isPresent on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Optional { value }) => {
                    push!(WideValue::Int(i32::from(value.is_some())));
                }
                _ => return Err(VmError::TypeMismatch("Optional.isPresent on non-optional")),
            }
        }
        PureJdkOp::OptionalIsEmpty => {
            let h = pop_ref_handle!("Optional.isEmpty on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Optional { value }) => {
                    push!(WideValue::Int(i32::from(value.is_none())));
                }
                _ => return Err(VmError::TypeMismatch("Optional.isEmpty on non-optional")),
            }
        }
        PureJdkOp::OptionalGet => {
            let h = pop_ref_handle!("Optional.get on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Optional { value: Some(v) }) => push!(v.clone()),
                Some(ArenaPayload::Optional { value: None }) => {
                    return Err(VmError::TypeMismatch("Optional.get on empty Optional"))
                }
                _ => return Err(VmError::TypeMismatch("Optional.get on non-optional")),
            }
        }
        PureJdkOp::OptionalOrElse => {
            let fallback = pop!();
            let h = pop_ref_handle!("Optional.orElse on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::Optional { value: Some(v) }) => push!(v.clone()),
                Some(ArenaPayload::Optional { value: None }) => push!(fallback),
                _ => return Err(VmError::TypeMismatch("Optional.orElse on non-optional")),
            }
        }
        // --- Bounded hook-local Enum ---
        PureJdkOp::EnumName => {
            let h = pop_ref_handle!("Enum.name on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::EnumInstance { name, .. }) => push!(WideValue::Str(name.clone())),
                _ => return Err(VmError::TypeMismatch("Enum.name on non-enum")),
            }
        }
        PureJdkOp::EnumOrdinal => {
            let h = pop_ref_handle!("Enum.ordinal on null/non-ref");
            match arena.get(h) {
                Some(ArenaPayload::EnumInstance { ordinal, .. }) => push!(WideValue::Int(*ordinal)),
                _ => return Err(VmError::TypeMismatch("Enum.ordinal on non-enum")),
            }
        }
        PureJdkOp::EnumCompareTo => {
            let other_h = pop_ref_handle!("Enum.compareTo null arg");
            let self_h = pop_ref_handle!("Enum.compareTo null receiver");
            match (arena.get(self_h), arena.get(other_h)) {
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
                ) if c1 == c2 => push!(WideValue::Int(o1.wrapping_sub(*o2))),
                _ => return Err(VmError::TypeMismatch("Enum.compareTo incompatible enums")),
            }
        }
        // --- Bounded hook-local Throwable accessors ---
        PureJdkOp::ThrowableGetMessage => {
            let recv = pop!();
            if matches!(recv, WideValue::Ref(0)) {
                return Err(VmError::TypeMismatch("Throwable.getMessage on null"));
            }
            match extract_throwable_message(&recv, arena) {
                Some(msg) => push!(WideValue::Str(msg)),
                None => push!(WideValue::Ref(0)),
            }
        }
        PureJdkOp::ThrowableGetCause => {
            let h = pop_ref_handle!("Throwable.getCause on null");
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
        // --- Non-reflective ClassToken / Enum.valueOf / EnumSet / String.format ---
        PureJdkOp::ObjectGetClass => {
            let recv = pop!();
            if matches!(recv, WideValue::Ref(0)) || !recv.is_ref_kind() {
                return Err(VmError::TypeMismatch("Object.getClass on null"));
            }
            let cls = resolve_runtime_class(&recv, arena, host)
                .map(Cow::into_owned)
                .ok_or(VmError::TypeMismatch("Object.getClass unknown runtime type"))?;
            let h = arena.intern_class_token(&cls)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::ClassGetName => {
            let h = pop_ref_handle!("Class.getName on null");
            let name = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => class.replace('/', "."),
                _ => return Err(VmError::TypeMismatch("Class.getName requires ClassToken")),
            };
            push_str_bounded!(name);
        }
        PureJdkOp::ClassGetSimpleName => {
            let h = pop_ref_handle!("Class.getSimpleName on null");
            let simple = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => class
                    .rsplit(['/', '$'])
                    .next()
                    .unwrap_or(class.as_str())
                    .to_string(),
                _ => return Err(VmError::TypeMismatch("Class.getSimpleName requires ClassToken")),
            };
            push_str_bounded!(simple);
        }
        PureJdkOp::ClassIsInstance => {
            let obj = pop!();
            let h = pop_ref_handle!("Class.isInstance on null");
            let target = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => return Err(VmError::TypeMismatch("Class.isInstance requires ClassToken")),
            };
            let matches = if matches!(obj, WideValue::Ref(0)) {
                false
            } else if let Some(actual) = resolve_runtime_class(&obj, arena, host) {
                shim_surface().is_assignable(actual.as_ref(), &target)
            } else {
                false
            };
            push!(WideValue::Int(i32::from(matches)));
        }
        PureJdkOp::ClassCast => {
            let obj = pop!();
            let h = pop_ref_handle!("Class.cast on null");
            let target = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => return Err(VmError::TypeMismatch("Class.cast requires ClassToken")),
            };
            if !matches!(obj, WideValue::Ref(0)) {
                let actual = resolve_runtime_class(&obj, arena, host)
                    .map(Cow::into_owned)
                    .ok_or(VmError::TypeMismatch("Class.cast unknown object type"))?;
                if !shim_surface().is_assignable(&actual, &target) {
                    return Err(VmError::ClassCastFailed {
                        actual,
                        expected: target,
                    });
                }
            }
            push!(obj);
        }
        PureJdkOp::ClassIsAssignableFrom => {
            let other_h = pop_ref_handle!("Class.isAssignableFrom arg null");
            let self_h = pop_ref_handle!("Class.isAssignableFrom recv null");
            let (self_cls, other_cls) = match (arena.get(self_h), arena.get(other_h)) {
                (
                    Some(ArenaPayload::ClassToken { class: s }),
                    Some(ArenaPayload::ClassToken { class: o }),
                ) => (s.clone(), o.clone()),
                _ => {
                    return Err(VmError::TypeMismatch(
                        "Class.isAssignableFrom requires ClassToken operands",
                    ))
                }
            };
            push!(WideValue::Int(i32::from(
                shim_surface().is_assignable(&other_cls, &self_cls)
            )));
        }
        PureJdkOp::ClassIsEnum => {
            let h = pop_ref_handle!("Class.isEnum on null");
            let is_enum = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => {
                    shim_surface().is_assignable(class, "java/lang/Enum")
                        && class != "java/lang/Enum"
                }
                _ => return Err(VmError::TypeMismatch("Class.isEnum requires ClassToken")),
            };
            push!(WideValue::Int(i32::from(is_enum)));
        }
        PureJdkOp::ClassIsPrimitive => {
            let h = pop_ref_handle!("Class.isPrimitive on null");
            let is_prim = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => matches!(
                    class.as_str(),
                    "Z" | "B" | "C" | "S" | "I" | "J" | "F" | "D" | "V"
                        | "boolean" | "byte" | "char" | "short" | "int" | "long" | "float" | "double" | "void"
                ),
                _ => return Err(VmError::TypeMismatch("Class.isPrimitive requires ClassToken")),
            };
            push!(WideValue::Int(i32::from(is_prim)));
        }
        PureJdkOp::ClassGetEnumConstants => {
            let h = pop_ref_handle!("Class.getEnumConstants on null");
            let cls = match arena.get(h) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => {
                    return Err(VmError::TypeMismatch(
                        "Class.getEnumConstants requires ClassToken",
                    ))
                }
            };
            let is_enum = shim_surface().is_assignable(&cls, "java/lang/Enum")
                && cls != "java/lang/Enum";
            if !is_enum {
                push!(WideValue::Ref(0));
            } else {
                let names: Vec<String> = shim_surface()
                    .class(&cls)
                    .map(|row| {
                        let expected_desc = format!(":L{cls};");
                        row.fields
                            .iter()
                            .filter_map(|f| f.strip_suffix(&expected_desc))
                            .filter(|n| !n.starts_with('$'))
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let mut handles = Vec::with_capacity(names.len().min(MAX_ARENA_ARRAY_LEN));
                for (ord, name) in names.into_iter().take(MAX_ARENA_ARRAY_LEN).enumerate() {
                    let eh = arena.alloc(ArenaPayload::EnumInstance {
                        class: cls.clone(),
                        name,
                        ordinal: ord as i32,
                    })?;
                    handles.push(WideValue::Ref(eh));
                }
                let arr_h = arena.alloc(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    element_class: Some(cls),
                    elements: handles,
                })?;
                push!(WideValue::Ref(arr_h));
            }
        }
        PureJdkOp::EnumValueOf => {
            let WideValue::Str(name) = pop!() else {
                return Err(VmError::TypeMismatch("Enum.valueOf name must be non-null String"));
            };
            let cls_h = pop_ref_handle!("Enum.valueOf class is null");
            let cls = match arena.get(cls_h) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => return Err(VmError::TypeMismatch("Enum.valueOf requires ClassToken")),
            };
            if name.is_empty() || is_forbidden_class(&cls) {
                return Err(VmError::TypeMismatch("Enum.valueOf invalid enum class or name"));
            }
            let ordinal = if let Some(row) = shim_surface().class(&cls) {
                let expected_desc = format!(":L{cls};");
                let constants: Vec<&str> = row
                    .fields
                    .iter()
                    .filter_map(|f| f.strip_suffix(&expected_desc))
                    .filter(|n| !n.starts_with('$'))
                    .collect();
                if !constants.is_empty() {
                    match constants.iter().position(|c| *c == name) {
                        Some(pos) => pos as i32,
                        None => {
                            return Err(VmError::TypeMismatch(
                                "Enum.valueOf unknown enum constant",
                            ))
                        }
                    }
                } else {
                    0
                }
            } else {
                0
            };
            let eh = arena.alloc(ArenaPayload::EnumInstance {
                class: cls,
                name,
                ordinal,
            })?;
            push!(WideValue::Ref(eh));
        }
        PureJdkOp::EnumSetNoneOf => {
            let cls_h = pop_ref_handle!("EnumSet.noneOf class is null");
            if !matches!(arena.get(cls_h), Some(ArenaPayload::ClassToken { .. })) {
                return Err(VmError::TypeMismatch("EnumSet.noneOf requires ClassToken"));
            }
            let h = arena.alloc_set("java/util/EnumSet", Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::EnumSetAllOf => {
            let cls_h = pop_ref_handle!("EnumSet.allOf class is null");
            let cls = match arena.get(cls_h) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => return Err(VmError::TypeMismatch("EnumSet.allOf requires ClassToken")),
            };
            let mut items = Vec::new();
            if let Some(row) = shim_surface().class(&cls) {
                let expected_desc = format!(":L{cls};");
                for (ord, cname) in row
                    .fields
                    .iter()
                    .filter_map(|f| f.strip_suffix(&expected_desc))
                    .filter(|n| !n.starts_with('$'))
                    .take(MAX_ARENA_ARRAY_LEN)
                    .enumerate()
                {
                    let eh = arena.alloc(ArenaPayload::EnumInstance {
                        class: cls.clone(),
                        name: cname.to_string(),
                        ordinal: ord as i32,
                    })?;
                    items.push(WideValue::Ref(eh));
                }
            }
            let h = arena.alloc_set("java/util/EnumSet", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::EnumSetOf(n) => {
            let mut raw = Vec::with_capacity(usize::from(n));
            for _ in 0..n {
                let item = pop!();
                if matches!(item, WideValue::Ref(0)) {
                    return Err(VmError::TypeMismatch("EnumSet.of rejects null element"));
                }
                raw.push(item);
            }
            raw.reverse();
            let mut items = Vec::new();
            for item in raw {
                if !items.iter().any(|x| wide_values_equal(x, &item, arena)) {
                    items.push(item);
                }
            }
            let h = arena.alloc_set("java/util/EnumSet", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::EnumSetOfVarargs => {
            let rest_arr = pop!();
            let first = pop!();
            if matches!(first, WideValue::Ref(0)) {
                return Err(VmError::TypeMismatch("EnumSet.of rejects null first element"));
            }
            let mut items = vec![first];
            if let WideValue::Ref(arr_h) = rest_arr {
                if arr_h != 0 {
                    let elems = match arena.get(arr_h) {
                        Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                        _ => return Err(VmError::TypeMismatch("EnumSet.of varargs expects array")),
                    };
                    for item in elems {
                        if matches!(item, WideValue::Ref(0)) {
                            return Err(VmError::TypeMismatch("EnumSet.of rejects null vararg"));
                        }
                        if !items.iter().any(|x| wide_values_equal(x, &item, arena)) {
                            items.push(item);
                        }
                    }
                }
            }
            let h = arena.alloc_set("java/util/EnumSet", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::EnumSetCopyOf => {
            let col = pop!();
            let raw = extract_collection_items(&col, arena)?;
            let mut items = Vec::new();
            for item in raw {
                if !items.iter().any(|x| wide_values_equal(x, &item, arena)) {
                    items.push(item);
                }
            }
            let h = arena.alloc_set("java/util/EnumSet", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::EnumSetComplementOf => {
            let src = pop!();
            let present = extract_collection_items(&src, arena)?;
            let cls_opt = present.iter().find_map(|v| match v {
                WideValue::Ref(eh) => match arena.get(*eh) {
                    Some(ArenaPayload::EnumInstance { class, .. }) => Some(class.clone()),
                    _ => None,
                },
                _ => None,
            });
            let mut items = Vec::new();
            if let Some(cls) = cls_opt {
                if let Some(row) = shim_surface().class(&cls) {
                    let expected_desc = format!(":L{cls};");
                    for (ord, cname) in row
                        .fields
                        .iter()
                        .filter_map(|f| f.strip_suffix(&expected_desc))
                        .filter(|n| !n.starts_with('$'))
                        .take(MAX_ARENA_ARRAY_LEN)
                        .enumerate()
                    {
                        let already = present.iter().any(|v| match v {
                            WideValue::Ref(eh) => matches!(
                                arena.get(*eh),
                                Some(ArenaPayload::EnumInstance { name, .. }) if name == cname
                            ),
                            _ => false,
                        });
                        if !already {
                            let eh = arena.alloc(ArenaPayload::EnumInstance {
                                class: cls.clone(),
                                name: cname.to_string(),
                                ordinal: ord as i32,
                            })?;
                            items.push(WideValue::Ref(eh));
                        }
                    }
                }
            }
            let h = arena.alloc_set("java/util/EnumSet", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StringFormat2 | PureJdkOp::StringFormatted => {
            let args_val = pop!();
            let WideValue::Str(fmt) = pop!() else {
                return Err(VmError::TypeMismatch("String.format expects String format"));
            };
            let args = match args_val {
                WideValue::Ref(0) => Vec::new(),
                WideValue::Ref(h) => match arena.get(h) {
                    Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                    _ => return Err(VmError::TypeMismatch("String.format expects Object[]")),
                },
                _ => return Err(VmError::TypeMismatch("String.format expects Object[]")),
            };
            let formatted = format_java_printf(&fmt, &args, arena)?;
            push_str_bounded!(formatted);
        }
        PureJdkOp::StringFormatLocale => {
            let args_val = pop!();
            let WideValue::Str(fmt) = pop!() else {
                return Err(VmError::TypeMismatch("String.format expects String format"));
            };
            let _locale = pop!();
            let args = match args_val {
                WideValue::Ref(0) => Vec::new(),
                WideValue::Ref(h) => match arena.get(h) {
                    Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                    _ => return Err(VmError::TypeMismatch("String.format expects Object[]")),
                },
                _ => return Err(VmError::TypeMismatch("String.format expects Object[]")),
            };
            let formatted = format_java_printf(&fmt, &args, arena)?;
            push_str_bounded!(formatted);
        }
        PureJdkOp::StringToLowerCaseLocale => {
            let _locale = pop!();
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.toLowerCase(Locale) expects String"));
            };
            push_str_bounded!(s.to_lowercase());
        }
        PureJdkOp::StringToUpperCaseLocale => {
            let _locale = pop!();
            let WideValue::Str(s) = pop!() else {
                return Err(VmError::TypeMismatch("String.toUpperCase(Locale) expects String"));
            };
            push_str_bounded!(s.to_uppercase());
        }
        _ => {
            return super::execute_pure_jdk_op_streams::execute_pure_jdk_op_streams(
                op, stack, slots, max_stack, caller, host, fuel, executed, arena, depth,
            );
        }
    }
    Ok(())
}
