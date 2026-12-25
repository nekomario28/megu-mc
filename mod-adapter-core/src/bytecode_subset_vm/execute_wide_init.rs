// SPDX-License-Identifier: LGPL-3.0-or-later
//! `invokespecial <init>` for the widened interpreter: pop the receiver and arguments, resolve
//! the constructor payload for the class/descriptor pair, and install it on the existing arena
//! object (never a second allocation).

use super::*;

/// Apply `invokespecial <init>` to the top-of-stack arena object.
pub(super) fn wide_invoke_init(
    class: &str,
    descriptor: &str,
    params: &[WideType],
    stack: &mut Vec<WideValue>,
    slots: &mut usize,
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
    let mut call_args: Vec<WideValue> = Vec::with_capacity(params.len());
    for want in params.iter().rev() {
        let value = pop!();
        let ty_ok = value.ty() == *want
            || (*want == WideType::Ref && value.is_ref_kind());
        if !ty_ok {
            return Err(VmError::TypeMismatch("constructor argument kind"));
        }
        call_args.push(value);
    }
    call_args.reverse();
    let receiver = pop!();
    let WideValue::Ref(handle) = receiver else {
        return Err(VmError::TypeMismatch(
            "invokespecial <init> receiver is not an arena object",
        ));
    };
    let init_payload: Option<ArenaPayload> = match class {
        "java/util/ArrayList"
        | "java/util/LinkedList"
        | "java/util/Vector"
        | "java/util/Stack"
        | "java/util/ArrayDeque"
        | "java/util/PriorityQueue"
        | "java/util/concurrent/CopyOnWriteArrayList"
        | "java/util/concurrent/ConcurrentLinkedQueue"
        | "java/util/concurrent/ConcurrentLinkedDeque" => {
            let static_cls = match class {
                "java/util/ArrayList" => "java/util/ArrayList",
                "java/util/LinkedList" => "java/util/LinkedList",
                "java/util/Vector" => "java/util/Vector",
                "java/util/Stack" => "java/util/Stack",
                "java/util/ArrayDeque" => "java/util/ArrayDeque",
                "java/util/PriorityQueue" => "java/util/PriorityQueue",
                "java/util/concurrent/CopyOnWriteArrayList" => {
                    "java/util/concurrent/CopyOnWriteArrayList"
                }
                "java/util/concurrent/ConcurrentLinkedQueue" => {
                    "java/util/concurrent/ConcurrentLinkedQueue"
                }
                _ => "java/util/concurrent/ConcurrentLinkedDeque",
            };
            let items = if descriptor == "(Ljava/util/Collection;)V" {
                extract_collection_items(&call_args[0], arena)?
            } else if descriptor == "([Ljava/lang/Object;)V" {
                match &call_args[0] {
                    WideValue::Ref(h) => match arena.get(*h) {
                        Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                        _ => Vec::new(),
                    },
                    _ => Vec::new(),
                }
            } else {
                Vec::new()
            };
            if items.len() > MAX_ARENA_ARRAY_LEN {
                return Err(VmError::ArenaExhausted("arena list element cap"));
            }
            Some(ArenaPayload::List {
                class: static_cls,
                items,
            })
        }
        "java/util/HashMap"
        | "java/util/LinkedHashMap"
        | "java/util/TreeMap"
        | "java/util/EnumMap"
        | "java/util/IdentityHashMap"
        | "java/util/WeakHashMap"
        | "java/util/Hashtable"
        | "java/util/Properties"
        | "java/util/concurrent/ConcurrentHashMap"
        | "java/util/concurrent/ConcurrentSkipListMap" => {
            let static_cls = match class {
                "java/util/HashMap" => "java/util/HashMap",
                "java/util/LinkedHashMap" => "java/util/LinkedHashMap",
                "java/util/TreeMap" => "java/util/TreeMap",
                "java/util/EnumMap" => "java/util/EnumMap",
                "java/util/IdentityHashMap" => "java/util/IdentityHashMap",
                "java/util/WeakHashMap" => "java/util/WeakHashMap",
                "java/util/Hashtable" => "java/util/Hashtable",
                "java/util/Properties" => "java/util/Properties",
                "java/util/concurrent/ConcurrentSkipListMap" => {
                    "java/util/concurrent/ConcurrentSkipListMap"
                }
                _ => "java/util/concurrent/ConcurrentHashMap",
            };
            let entries = if descriptor == "(Ljava/util/Map;)V"
                || descriptor == "(Ljava/util/SortedMap;)V"
                || descriptor == "(Ljava/util/EnumMap;)V"
                || descriptor == "(Ljava/util/Properties;)V"
            {
                extract_map_entries(&call_args[0], arena)?
            } else {
                Vec::new()
            };
            if entries.len() > MAX_ARENA_ARRAY_LEN {
                return Err(VmError::ArenaExhausted("arena map entry cap"));
            }
            Some(ArenaPayload::Map {
                class: static_cls,
                entries,
            })
        }
        "java/util/HashSet"
        | "java/util/LinkedHashSet"
        | "java/util/TreeSet"
        | "java/util/concurrent/CopyOnWriteArraySet"
        | "java/util/concurrent/ConcurrentSkipListSet" => {
            let static_cls = match class {
                "java/util/HashSet" => "java/util/HashSet",
                "java/util/LinkedHashSet" => "java/util/LinkedHashSet",
                "java/util/TreeSet" => "java/util/TreeSet",
                "java/util/concurrent/ConcurrentSkipListSet" => {
                    "java/util/concurrent/ConcurrentSkipListSet"
                }
                _ => "java/util/concurrent/CopyOnWriteArraySet",
            };
            let mut items = Vec::new();
            if descriptor == "(Ljava/util/Collection;)V"
                || descriptor == "(Ljava/util/SortedSet;)V"
            {
                for elem in extract_collection_items(&call_args[0], arena)? {
                    if !items.iter().any(|x| wide_values_equal(x, &elem, arena)) {
                        if items.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted(
                                "arena set element cap",
                            ));
                        }
                        items.push(elem);
                    }
                }
            }
            Some(ArenaPayload::Set {
                class: static_cls,
                items,
            })
        }
        "java/lang/String" => {
            let s = match descriptor {
                "()V" => String::new(),
                "(Ljava/lang/String;)V"
                | "(Ljava/lang/StringBuilder;)V"
                | "(Ljava/lang/StringBuffer;)V" => {
                    extract_char_sequence(&call_args[0], arena)?
                }
                "([C)V" | "([CII)V" => {
                    let arr_h = match call_args[0] {
                        WideValue::Ref(h) => h,
                        _ => return Err(VmError::TypeMismatch("new String(char[])")),
                    };
                    let units: Vec<u16> = match arena.get(arr_h) {
                        Some(ArenaPayload::Array { elements, .. }) => elements
                            .iter()
                            .map(|v| match v {
                                WideValue::Int(i) => *i as u16,
                                _ => 0,
                            })
                            .collect(),
                        _ => return Err(VmError::TypeMismatch("expected char[]")),
                    };
                    let (off, len) = if call_args.len() >= 3 {
                        match (&call_args[1], &call_args[2]) {
                            (WideValue::Int(o), WideValue::Int(l)) => {
                                (*o as usize, *l as usize)
                            }
                            _ => (0, units.len()),
                        }
                    } else {
                        (0, units.len())
                    };
                    String::from_utf16_lossy(&units[off.min(units.len())..(off + len).min(units.len())])
                }
                "([III)V" => {
                    let arr_h = match call_args[0] {
                        WideValue::Ref(h) => h,
                        _ => return Err(VmError::TypeMismatch("new String(int[],int,int)")),
                    };
                    let cps: Vec<u32> = match arena.get(arr_h) {
                        Some(ArenaPayload::Array { elements, .. }) => elements
                            .iter()
                            .map(|v| match v {
                                WideValue::Int(i) => *i as u32,
                                _ => 0,
                            })
                            .collect(),
                        _ => return Err(VmError::TypeMismatch("expected int[]")),
                    };
                    let (off, len) = match (call_args.get(1), call_args.get(2)) {
                        (Some(WideValue::Int(o)), Some(WideValue::Int(l))) => {
                            ((*o).max(0) as usize, (*l).max(0) as usize)
                        }
                        _ => (0, cps.len()),
                    };
                    cps[off.min(cps.len())..(off.saturating_add(len)).min(cps.len())]
                        .iter()
                        .map(|&cp| char::from_u32(cp).unwrap_or('\u{FFFD}'))
                        .collect()
                }
                _ => {
                    let arr_h = match call_args.first() {
                        Some(WideValue::Ref(h)) => *h,
                        _ => 0,
                    };
                    let bytes: Vec<u8> = match arena.get(arr_h) {
                        Some(ArenaPayload::Array { elements, .. }) => elements
                            .iter()
                            .map(|v| match v {
                                WideValue::Int(i) => *i as u8,
                                _ => 0,
                            })
                            .collect(),
                        _ => Vec::new(),
                    };
                    let (off, len) = match (call_args.get(1), call_args.get(2)) {
                        (Some(WideValue::Int(o)), Some(WideValue::Int(l))) => {
                            (*o as usize, *l as usize)
                        }
                        _ => (0, bytes.len()),
                    };
                    String::from_utf8_lossy(&bytes[off.min(bytes.len())..(off + len).min(bytes.len())]).into_owned()
                }
            };
            Some(ArenaPayload::StringBuilder { buf: s })
        }
        "java/util/UUID" => {
            let (msb, lsb) = match (call_args.first(), call_args.get(1)) {
                (Some(WideValue::Long(m)), Some(WideValue::Long(l))) => (*m, *l),
                _ => (0, 0),
            };
            Some(ArenaPayload::Uuid { msb, lsb })
        }
        "java/math/MathContext" => {
            let (precision, rounding_mode) = match call_args.first() {
                Some(WideValue::Int(p)) => {
                    if *p < 0 {
                        return Err(VmError::TypeMismatch("MathContext negative precision"));
                    }
                    let mode = match call_args.get(1) {
                        Some(WideValue::Ref(rh)) if *rh != 0 => match arena.get(*rh) {
                            Some(ArenaPayload::ConstToken { tag, .. }) => (*tag).to_string(),
                            _ => "HALF_UP".to_string(),
                        },
                        _ => "HALF_UP".to_string(),
                    };
                    (*p, mode)
                }
                _ => (0, "HALF_UP".to_string()),
            };
            Some(ArenaPayload::MathContext {
                precision,
                rounding_mode,
            })
        }
        "java/util/BitSet" => Some(ArenaPayload::BitSet { bits: Vec::new() }),
        "java/util/StringJoiner" => {
            let delimiter = extract_char_sequence(&call_args[0], arena)?;
            let (prefix, suffix) = if call_args.len() >= 3 {
                (
                    extract_char_sequence(&call_args[1], arena)?,
                    extract_char_sequence(&call_args[2], arena)?,
                )
            } else {
                (String::new(), String::new())
            };
            Some(ArenaPayload::StringJoiner {
                delimiter,
                prefix,
                suffix,
                parts: Vec::new(),
                empty_value: None,
            })
        }
        "java/lang/Object" => Some(ArenaPayload::Object {
            class: "java/lang/Object".to_string(),
            descriptor: Some(descriptor.to_string()),
            args: Vec::new(),
        }),
        "java/lang/ThreadLocal" | "io/netty/util/concurrent/FastThreadLocal" => {
            Some(ArenaPayload::ThreadLocalCell {
                initial: None,
                value: None,
            })
        }
        "java/net/URI" => {
            let raw = match call_args.len() {
                1 => wide_value_to_string(&call_args[0], arena),
                3 => format!(
                    "{}:{}{}",
                    wide_value_to_string(&call_args[0], arena),
                    wide_value_to_string(&call_args[1], arena),
                    match &call_args[2] {
                        WideValue::Ref(0) => String::new(),
                        v => format!("#{}", wide_value_to_string(v, arena)),
                    }
                ),
                4 => format!(
                    "{}://{}{}{}",
                    wide_value_to_string(&call_args[0], arena),
                    wide_value_to_string(&call_args[1], arena),
                    wide_value_to_string(&call_args[2], arena),
                    match &call_args[3] {
                        WideValue::Ref(0) => String::new(),
                        v => format!("#{}", wide_value_to_string(v, arena)),
                    }
                ),
                5 => format!(
                    "{}://{}{}{}{}",
                    wide_value_to_string(&call_args[0], arena),
                    wide_value_to_string(&call_args[1], arena),
                    wide_value_to_string(&call_args[2], arena),
                    match &call_args[3] {
                        WideValue::Ref(0) => String::new(),
                        v => format!("?{}", wide_value_to_string(v, arena)),
                    },
                    match &call_args[4] {
                        WideValue::Ref(0) => String::new(),
                        v => format!("#{}", wide_value_to_string(v, arena)),
                    }
                ),
                7 => {
                    let port = match call_args[3] {
                        WideValue::Int(p) if p >= 0 => format!(":{p}"),
                        _ => String::new(),
                    };
                    format!(
                        "{}://{}{}{}{}{}",
                        wide_value_to_string(&call_args[0], arena),
                        wide_value_to_string(&call_args[2], arena),
                        port,
                        wide_value_to_string(&call_args[4], arena),
                        match &call_args[5] {
                            WideValue::Ref(0) => String::new(),
                            v => format!("?{}", wide_value_to_string(v, arena)),
                        },
                        match &call_args[6] {
                            WideValue::Ref(0) => String::new(),
                            v => format!("#{}", wide_value_to_string(v, arena)),
                        }
                    )
                }
                _ => String::new(),
            };
            Some(ArenaPayload::UriValue { raw })
        }
        "com/google/common/util/concurrent/AtomicDouble" => {
            let value = match call_args.first() {
                Some(WideValue::Double(d)) => *d,
                _ => 0.0,
            };
            Some(ArenaPayload::AtomicDoubleCell { value })
        }
        "java/lang/ref/WeakReference" => Some(ArenaPayload::Atomic {
            class: "java/lang/ref/WeakReference",
            value: call_args.first().cloned().unwrap_or(WideValue::Ref(0)),
        }),
        "java/lang/ref/SoftReference" => Some(ArenaPayload::Atomic {
            class: "java/lang/ref/SoftReference",
            value: call_args.first().cloned().unwrap_or(WideValue::Ref(0)),
        }),
        "java/util/concurrent/atomic/AtomicInteger" => Some(ArenaPayload::Atomic {
            class: "java/util/concurrent/atomic/AtomicInteger",
            value: call_args.first().cloned().unwrap_or(WideValue::Int(0)),
        }),
        "java/util/concurrent/atomic/AtomicLong" => Some(ArenaPayload::Atomic {
            class: "java/util/concurrent/atomic/AtomicLong",
            value: call_args.first().cloned().unwrap_or(WideValue::Long(0)),
        }),
        "java/util/concurrent/atomic/AtomicBoolean" => Some(ArenaPayload::Atomic {
            class: "java/util/concurrent/atomic/AtomicBoolean",
            value: call_args.first().cloned().unwrap_or(WideValue::Int(0)),
        }),
        "java/util/concurrent/atomic/AtomicReference" => Some(ArenaPayload::Atomic {
            class: "java/util/concurrent/atomic/AtomicReference",
            value: call_args.first().cloned().unwrap_or(WideValue::Ref(0)),
        }),
        "java/util/concurrent/atomic/LongAdder" => Some(ArenaPayload::Atomic {
            class: "java/util/concurrent/atomic/LongAdder",
            value: WideValue::Long(0),
        }),
        "java/util/concurrent/atomic/DoubleAdder" => Some(ArenaPayload::Atomic {
            class: "java/util/concurrent/atomic/DoubleAdder",
            value: WideValue::Double(0.0),
        }),
        "com/google/gson/reflect/TypeToken" => Some(ArenaPayload::Object {
            class: "com/google/gson/reflect/TypeToken".to_string(),
            descriptor: Some("()V".to_string()),
            args: vec![WideValue::Str("java/lang/Object".to_string())],
        }),
        "java/math/BigInteger" => {
            let val = match call_args.first() {
                Some(WideValue::Str(s)) => {
                    let radix = match call_args.get(1) {
                        Some(WideValue::Int(r)) => *r as u32,
                        _ => 10,
                    };
                    i128::from_str_radix(s.trim(), radix)
                        .map(|x| x.to_string())
                        .unwrap_or_else(|_| s.clone())
                }
                _ => "0".to_string(),
            };
            Some(ArenaPayload::BigNum {
                class: "java/math/BigInteger",
                value: val,
            })
        }
        "java/math/BigDecimal" => {
            let val = match call_args.first() {
                Some(WideValue::Str(s)) => s.clone(),
                Some(WideValue::Double(d)) => d.to_string(),
                Some(WideValue::Int(i)) => i.to_string(),
                Some(WideValue::Long(l)) => l.to_string(),
                Some(WideValue::Ref(h)) => match arena.get(*h) {
                    Some(ArenaPayload::BigNum { value, .. }) => value.clone(),
                    Some(ArenaPayload::Array { elements, .. }) => elements
                        .iter()
                        .filter_map(|v| match v {
                            WideValue::Int(c) => char::from_u32(*c as u32),
                            _ => None,
                        })
                        .collect(),
                    _ => "0".to_string(),
                },
                _ => "0".to_string(),
            };
            Some(ArenaPayload::BigNum {
                class: "java/math/BigDecimal",
                value: val,
            })
        }
        "java/util/Observable" => Some(ArenaPayload::Object {
            class: "java/util/Observable".to_string(),
            descriptor: Some("()V".to_string()),
            args: Vec::new(),
        }),
        "java/io/ByteArrayOutputStream" => Some(ArenaPayload::ByteBuf {
            class: "java/io/ByteArrayOutputStream",
            bytes: Vec::new(),
            reader_idx: 0,
            writer_idx: 0,
            big_endian: true,
        }),
        "java/io/ByteArrayInputStream" => {
            let arr_h = match call_args.first() {
                Some(WideValue::Ref(h)) => *h,
                _ => 0,
            };
            let all: Vec<u8> = match arena.get(arr_h) {
                Some(ArenaPayload::Array { elements, .. }) => elements
                    .iter()
                    .map(|v| match v {
                        WideValue::Int(i) => *i as u8,
                        _ => 0,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let (off, len) = match (call_args.get(1), call_args.get(2)) {
                (Some(WideValue::Int(o)), Some(WideValue::Int(l))) => {
                    (*o as usize, *l as usize)
                }
                _ => (0, all.len()),
            };
            let slice = all[off.min(all.len())..(off + len).min(all.len())].to_vec();
            let n = slice.len();
            Some(ArenaPayload::ByteBuf {
                class: "java/io/ByteArrayInputStream",
                bytes: slice,
                reader_idx: 0,
                writer_idx: n,
                big_endian: true,
            })
        }
        "java/io/DataInputStream" | "java/io/DataOutputStream" => {
            let inner_h = match call_args.first() {
                Some(WideValue::Ref(h)) => *h,
                _ => 0,
            };
            let (bytes, r, w) = match arena.get(inner_h) {
                Some(ArenaPayload::ByteBuf {
                    bytes,
                    reader_idx,
                    writer_idx,
                    ..
                }) => (bytes.clone(), *reader_idx, *writer_idx),
                _ => (Vec::new(), 0, 0),
            };
            let static_cls = if class == "java/io/DataInputStream" {
                "java/io/DataInputStream"
            } else {
                "java/io/DataOutputStream"
            };
            Some(ArenaPayload::ByteBuf {
                class: static_cls,
                bytes,
                reader_idx: r,
                writer_idx: w,
                big_endian: true,
            })
        }
        "java/io/StringWriter" | "java/io/StringReader" => {
            let buf = if class == "java/io/StringReader" {
                call_args
                    .first()
                    .map(|v| extract_char_sequence(v, arena))
                    .transpose()?
                    .unwrap_or_default()
            } else {
                String::new()
            };
            Some(ArenaPayload::TextStream {
                class: if class == "java/io/StringReader" {
                    "java/io/StringReader"
                } else {
                    "java/io/StringWriter"
                },
                buf,
                cursor: 0,
            })
        }
        "java/io/BufferedInputStream" | "java/io/BufferedOutputStream" => {
            let inner_h = match call_args.first() {
                Some(WideValue::Ref(h)) => *h,
                _ => 0,
            };
            let (bytes, r, w) = match arena.get(inner_h) {
                Some(ArenaPayload::ByteBuf {
                    bytes,
                    reader_idx,
                    writer_idx,
                    ..
                }) => (bytes.clone(), *reader_idx, *writer_idx),
                _ => (Vec::new(), 0, 0),
            };
            Some(ArenaPayload::ByteBuf {
                class: if class == "java/io/BufferedInputStream" {
                    "java/io/BufferedInputStream"
                } else {
                    "java/io/BufferedOutputStream"
                },
                bytes,
                reader_idx: r,
                writer_idx: w,
                big_endian: true,
            })
        }
        "java/io/BufferedReader"
        | "java/io/BufferedWriter"
        | "java/io/InputStreamReader"
        | "java/io/OutputStreamWriter"
        | "java/io/PrintWriter"
        | "java/io/PrintStream" => {
            let inner_h = match call_args.first() {
                Some(WideValue::Ref(h)) => *h,
                _ => 0,
            };
            let (buf, cursor) = match arena.get(inner_h) {
                Some(ArenaPayload::TextStream { buf, cursor, .. }) => {
                    (buf.clone(), *cursor)
                }
                Some(ArenaPayload::StringBuilder { buf }) => (buf.clone(), 0),
                Some(ArenaPayload::ByteBuf {
                    bytes,
                    reader_idx,
                    writer_idx,
                    ..
                }) => {
                    let start = (*reader_idx).min(bytes.len());
                    let end = (*writer_idx).min(bytes.len()).max(start);
                    (
                        String::from_utf8_lossy(&bytes[start..end]).into_owned(),
                        0,
                    )
                }
                _ => (String::new(), 0),
            };
            let static_cls: &'static str = match class {
                "java/io/BufferedReader" => "java/io/BufferedReader",
                "java/io/BufferedWriter" => "java/io/BufferedWriter",
                "java/io/InputStreamReader" => "java/io/InputStreamReader",
                "java/io/OutputStreamWriter" => "java/io/OutputStreamWriter",
                "java/io/PrintWriter" => "java/io/PrintWriter",
                _ => "java/io/PrintStream",
            };
            Some(ArenaPayload::TextStream {
                class: static_cls,
                buf,
                cursor,
            })
        }
        "oshi/util/tuples/Pair" => Some(ArenaPayload::Tuple {
            class: "oshi/util/tuples/Pair",
            items: vec![
                call_args.first().cloned().unwrap_or(WideValue::Ref(0)),
                call_args.get(1).cloned().unwrap_or(WideValue::Ref(0)),
            ],
        }),
        "oshi/util/tuples/Triplet" => Some(ArenaPayload::Tuple {
            class: "oshi/util/tuples/Triplet",
            items: vec![
                call_args.first().cloned().unwrap_or(WideValue::Ref(0)),
                call_args.get(1).cloned().unwrap_or(WideValue::Ref(0)),
                call_args.get(2).cloned().unwrap_or(WideValue::Ref(0)),
            ],
        }),
        "oshi/util/tuples/Quartet" => Some(ArenaPayload::Tuple {
            class: "oshi/util/tuples/Quartet",
            items: (0..4)
                .map(|i| call_args.get(i).cloned().unwrap_or(WideValue::Ref(0)))
                .collect(),
        }),
        "oshi/util/tuples/Quintet" => Some(ArenaPayload::Tuple {
            class: "oshi/util/tuples/Quintet",
            items: (0..5)
                .map(|i| call_args.get(i).cloned().unwrap_or(WideValue::Ref(0)))
                .collect(),
        }),
        "java/util/GregorianCalendar" => Some(ArenaPayload::CalendarVal {
            millis: 0,
            tz: "UTC".to_string(),
        }),
        "com/mojang/authlib/GameProfile" => {
            let id = match call_args.first() {
                Some(WideValue::Ref(uh)) if *uh != 0 => match arena.get(*uh) {
                    Some(ArenaPayload::Uuid { msb, lsb }) => Some((*msb, *lsb)),
                    _ => None,
                },
                _ => None,
            };
            let name = match call_args.get(1) {
                Some(WideValue::Str(s)) => s.clone(),
                _ => String::new(),
            };
            Some(ArenaPayload::GameProfile { id, name })
        }
        "java/lang/StringBuilder" | "java/lang/StringBuffer" => {
            let buf = if descriptor == "(Ljava/lang/String;)V"
                || descriptor == "(Ljava/lang/CharSequence;)V"
            {
                extract_char_sequence(&call_args[0], arena)?
            } else {
                String::new()
            };
            if buf.len() > MAX_STRING_LEN {
                return Err(VmError::StringTooLong {
                    len: buf.len(),
                    max: MAX_STRING_LEN,
                });
            }
            Some(ArenaPayload::StringBuilder { buf })
        }
        "org/spongepowered/asm/mixin/injection/callback/CallbackInfo" => {
            let id = match call_args.first() {
                Some(WideValue::Str(s)) => s.clone(),
                _ => String::new(),
            };
            let cancellable = matches!(call_args.get(1), Some(WideValue::Int(v)) if *v != 0);
            Some(ArenaPayload::CallbackInfo {
                class: "org/spongepowered/asm/mixin/injection/callback/CallbackInfo",
                id,
                cancellable,
                cancelled: false,
                has_return_value: false,
                return_value: None,
            })
        }
        "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable" => {
            let id = match call_args.first() {
                Some(WideValue::Str(s)) => s.clone(),
                _ => String::new(),
            };
            let cancellable = matches!(call_args.get(1), Some(WideValue::Int(v)) if *v != 0);
            let (has_return_value, return_value) = match call_args.get(2) {
                Some(v) => (true, Some(v.clone())),
                None => (false, None),
            };
            Some(ArenaPayload::CallbackInfo {
                class: "org/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable",
                id,
                cancellable,
                cancelled: false,
                has_return_value,
                return_value,
            })
        }
        "com/google/gson/GsonBuilder" => Some(ArenaPayload::Gson {
            class: "com/google/gson/GsonBuilder",
            pretty_printing: false,
            disable_html_escaping: false,
            serialize_nulls: false,
        }),
        "com/google/gson/Gson" => Some(ArenaPayload::Gson {
            class: "com/google/gson/Gson",
            pretty_printing: false,
            disable_html_escaping: false,
            serialize_nulls: false,
        }),
        "java/util/concurrent/CompletableFuture" => Some(ArenaPayload::FutureVal {
            done: false,
            value: WideValue::Ref(0),
            error: None,
            cancelled: false,
        }),
        "java/util/concurrent/locks/ReentrantLock" => {
            Some(ArenaPayload::ReentrantLock {
                class: "java/util/concurrent/locks/ReentrantLock",
                hold_count: 0,
            })
        }
        "java/util/concurrent/locks/ReentrantReadWriteLock" => {
            Some(ArenaPayload::ReentrantLock {
                class: "java/util/concurrent/locks/ReentrantReadWriteLock",
                hold_count: 0,
            })
        }
        "java/util/concurrent/locks/StampedLock" => Some(ArenaPayload::StampedLock {
            stamp: 256,
            read_holds: 0,
            write_locked: false,
        }),
        "java/util/AbstractMap$SimpleEntry"
        | "java/util/AbstractMap$SimpleImmutableEntry" => {
            let (key, value) = if descriptor == "(Ljava/util/Map$Entry;)V" {
                match call_args.first() {
                    Some(WideValue::Ref(eh)) if is_arena_handle(*eh) => {
                        match arena.get(*eh) {
                            Some(ArenaPayload::MapEntry { key, value }) => {
                                (key.clone(), value.clone())
                            }
                            _ => (WideValue::Ref(0), WideValue::Ref(0)),
                        }
                    }
                    _ => (WideValue::Ref(0), WideValue::Ref(0)),
                }
            } else {
                (
                    call_args.first().cloned().unwrap_or(WideValue::Ref(0)),
                    call_args.get(1).cloned().unwrap_or(WideValue::Ref(0)),
                )
            };
            Some(ArenaPayload::MapEntry { key, value })
        }
        "java/awt/Point" => {
            let (x, y) = match descriptor {
                "(II)V" => (
                    match call_args.first() {
                        Some(WideValue::Int(i)) => *i,
                        _ => 0,
                    },
                    match call_args.get(1) {
                        Some(WideValue::Int(i)) => *i,
                        _ => 0,
                    },
                ),
                "(Ljava/awt/Point;)V" => match call_args.first() {
                    Some(WideValue::Ref(ph)) if is_arena_handle(*ph) => {
                        match arena.get(*ph) {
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
                        }
                    }
                    _ => (0, 0),
                },
                _ => (0, 0),
            };
            let mut fields = BTreeMap::new();
            fields.insert("x".to_string(), WideValue::Int(x));
            fields.insert("y".to_string(), WideValue::Int(y));
            Some(ArenaPayload::PoolObject {
                class: "java/awt/Point".to_string(),
                fields,
            })
        }
        "java/util/zip/CRC32" => Some(ArenaPayload::Object {
            class: "java/util/zip/CRC32".to_string(),
            descriptor: Some(descriptor.to_string()),
            args: vec![WideValue::Int(0)],
        }),
        "java/awt/Color" => {
            let clamp_u8 = |v: i32| v.clamp(0, 255) as u32;
            let clamp_f = |f: f32| (f.clamp(0.0, 1.0) * 255.0 + 0.5) as u32 & 0xFF;
            let argb: u32 = match descriptor {
                "(I)V" => {
                    let rgb = match call_args.first() {
                        Some(WideValue::Int(i)) => *i as u32,
                        _ => 0,
                    };
                    0xFF00_0000 | (rgb & 0x00FF_FFFF)
                }
                "(IZ)V" => {
                    let rgba = match call_args.first() {
                        Some(WideValue::Int(i)) => *i as u32,
                        _ => 0,
                    };
                    let has_alpha =
                        matches!(call_args.get(1), Some(WideValue::Int(i)) if *i != 0);
                    if has_alpha {
                        rgba
                    } else {
                        0xFF00_0000 | (rgba & 0x00FF_FFFF)
                    }
                }
                "(III)V" => {
                    let r = match call_args.first() {
                        Some(WideValue::Int(i)) => clamp_u8(*i),
                        _ => 0,
                    };
                    let g = match call_args.get(1) {
                        Some(WideValue::Int(i)) => clamp_u8(*i),
                        _ => 0,
                    };
                    let b = match call_args.get(2) {
                        Some(WideValue::Int(i)) => clamp_u8(*i),
                        _ => 0,
                    };
                    0xFF00_0000 | (r << 16) | (g << 8) | b
                }
                "(IIII)V" => {
                    let r = match call_args.first() {
                        Some(WideValue::Int(i)) => clamp_u8(*i),
                        _ => 0,
                    };
                    let g = match call_args.get(1) {
                        Some(WideValue::Int(i)) => clamp_u8(*i),
                        _ => 0,
                    };
                    let b = match call_args.get(2) {
                        Some(WideValue::Int(i)) => clamp_u8(*i),
                        _ => 0,
                    };
                    let a = match call_args.get(3) {
                        Some(WideValue::Int(i)) => clamp_u8(*i),
                        _ => 255,
                    };
                    (a << 24) | (r << 16) | (g << 8) | b
                }
                "(FFF)V" => {
                    let r = match call_args.first() {
                        Some(WideValue::Float(f)) => clamp_f(*f),
                        _ => 0,
                    };
                    let g = match call_args.get(1) {
                        Some(WideValue::Float(f)) => clamp_f(*f),
                        _ => 0,
                    };
                    let b = match call_args.get(2) {
                        Some(WideValue::Float(f)) => clamp_f(*f),
                        _ => 0,
                    };
                    0xFF00_0000 | (r << 16) | (g << 8) | b
                }
                "(FFFF)V" => {
                    let r = match call_args.first() {
                        Some(WideValue::Float(f)) => clamp_f(*f),
                        _ => 0,
                    };
                    let g = match call_args.get(1) {
                        Some(WideValue::Float(f)) => clamp_f(*f),
                        _ => 0,
                    };
                    let b = match call_args.get(2) {
                        Some(WideValue::Float(f)) => clamp_f(*f),
                        _ => 0,
                    };
                    let a = match call_args.get(3) {
                        Some(WideValue::Float(f)) => clamp_f(*f),
                        _ => 255,
                    };
                    (a << 24) | (r << 16) | (g << 8) | b
                }
                _ => 0xFF00_0000,
            };
            Some(ArenaPayload::Color { argb: argb as i32 })
        }
        "java/text/DecimalFormat"
        | "java/text/SimpleDateFormat"
        | "java/text/MessageFormat" => {
            let pattern = match call_args.first() {
                Some(WideValue::Str(s)) => s.clone(),
                _ => String::new(),
            };
            let max_frac = pattern
                .split_once('.')
                .map(|(_, frac)| {
                    frac.chars().filter(|c| *c == '0' || *c == '#').count()
                })
                .unwrap_or(3);
            let min_frac = pattern
                .split_once('.')
                .map(|(_, frac)| frac.chars().filter(|c| *c == '0').count())
                .unwrap_or(0);
            Some(ArenaPayload::DecimalFormat {
                class: match class {
                    "java/text/SimpleDateFormat" => "java/text/SimpleDateFormat",
                    "java/text/MessageFormat" => "java/text/MessageFormat",
                    _ => "java/text/DecimalFormat",
                },
                grouping: pattern.contains(','),
                pattern,
                max_fraction_digits: max_frac,
                min_fraction_digits: min_frac,
            })
        }
        "com/google/common/collect/ImmutableList$Builder" => Some(ArenaPayload::List {
            class: "com/google/common/collect/ImmutableList$Builder",
            items: Vec::new(),
        }),
        "com/google/common/collect/ImmutableSet$Builder"
        | "com/google/common/collect/ImmutableSortedSet$Builder" => {
            Some(ArenaPayload::Set {
                class: "com/google/common/collect/ImmutableSet$Builder",
                items: Vec::new(),
            })
        }
        "com/google/common/collect/ImmutableMap$Builder"
        | "com/google/common/collect/ImmutableBiMap$Builder"
        | "com/google/common/collect/ImmutableSortedMap$Builder" => {
            Some(ArenaPayload::Map {
                class: "com/google/common/collect/ImmutableMap$Builder",
                entries: Vec::new(),
            })
        }
        "java/util/Date" => {
            let millis = match call_args.first() {
                Some(WideValue::Long(ms)) => *ms,
                _ => 0,
            };
            Some(ArenaPayload::DateVal { millis })
        }
        _ => None,
    };
    match arena.get_mut(handle) {
        Some(slot) => {
            let matches_cls = matches!(
                slot,
                ArenaPayload::Object { class: allocated, .. }
                    if allocated.as_str() == class
            );
            if !matches_cls {
                return Err(VmError::TypeMismatch(
                    "constructor class does not match the allocation",
                ));
            }
            if let Some(payload) = init_payload {
                *slot = payload;
            } else if let ArenaPayload::Object {
                descriptor: slot_descriptor,
                args,
                ..
            } = slot
            {
                *slot_descriptor = Some(descriptor.to_string());
                *args = call_args;
            }
        }
        None => {
            return Err(VmError::TypeMismatch(
                "invokespecial <init> receiver is not an arena object",
            ))
        }
    }
    Ok(())
}
