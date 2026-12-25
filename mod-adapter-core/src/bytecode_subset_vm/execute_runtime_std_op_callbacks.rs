// SPDX-License-Identifier: LGPL-3.0-or-later
//! Runtime-standard opcode execution, part 2: threads and StampedLock, Throwable, awt colours,
//! text formatting, and the Wave 2/3 structural intrinsics.

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_runtime_std_op_callbacks(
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
        // --- Pure net/minecraft/Util leaves ---
        RuntimeStdOp::UtilPauseInIde => {
            let t = pop!();
            push!(t);
        }
        RuntimeStdOp::UtilLogAndPause1 => {
            let msg = wide_value_to_string(&pop!(), arena);
            arena.record_log(format!("[net/minecraft/Util ERROR] {msg}"));
        }
        RuntimeStdOp::UtilLogAndPause2 => {
            let ex = wide_value_to_string(&pop!(), arena);
            let msg = wide_value_to_string(&pop!(), arena);
            arena.record_log(format!("[net/minecraft/Util ERROR] {msg}: {ex}"));
        }
        RuntimeStdOp::UtilMemoize1 => {
            let inner = pop!();
            let h = arena.alloc_lambda(
                "java/util/function/Function".to_string(),
                "apply".to_string(),
                "$megu/builtin".to_string(),
                "memoize_1".to_string(),
                "(Ljava/lang/Object;)Ljava/lang/Object;".to_string(),
                true,
                vec![inner],
            )?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::UtilMemoize2 => {
            let inner = pop!();
            let h = arena.alloc_lambda(
                "java/util/function/BiFunction".to_string(),
                "apply".to_string(),
                "$megu/builtin".to_string(),
                "memoize_2".to_string(),
                "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;".to_string(),
                true,
                vec![inner],
            )?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::UtilGetOrElse => {
            let fallback = pop!();
            let oh = pop_ref_handle!("Util.getOrElse null Optional");
            let val = match arena.get(oh) {
                Some(ArenaPayload::Optional { value: Some(v) }) => v.clone(),
                Some(ArenaPayload::Optional { value: None }) => fallback,
                _ => return Err(VmError::TypeMismatch("expected Optional")),
            };
            push!(val);
        }
        RuntimeStdOp::UtilCopyAndPut => {
            let val = pop!();
            let key = pop!();
            let mh = pop_ref_handle!("Util.copyAndPut null Map");
            let mut entries = match arena.get(mh) {
                Some(ArenaPayload::Map { entries, .. }) => entries.clone(),
                _ => return Err(VmError::TypeMismatch("expected Map")),
            };
            if let Some(pos) = entries
                .iter()
                .position(|(ek, _)| wide_values_equal(ek, &key, arena))
            {
                entries[pos].1 = val;
            } else {
                if entries.len() >= MAX_ARENA_ARRAY_LEN {
                    return Err(VmError::ArenaExhausted("Util.copyAndPut map cap"));
                }
                entries.push((key, val));
            }
            let h = arena.alloc_map("java/util/LinkedHashMap", entries)?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::UtilMapValues => {
            let func = pop!();
            let mh = pop_ref_handle!("Util.mapValues null Map");
            let src = match arena.get(mh) {
                Some(ArenaPayload::Map { entries, .. }) => entries.clone(),
                _ => return Err(VmError::TypeMismatch("expected Map")),
            };
            let mut out = Vec::with_capacity(src.len());
            for (k, v) in src {
                let mv = invoke_arena_lambda(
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
                .unwrap_or(WideValue::Ref(0));
                out.push((k, mv));
            }
            let h = arena.alloc_map("java/util/LinkedHashMap", out)?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::UtilPrefix => {
            let consumer = pop!();
            let prefix = pop!();
            let h = arena.alloc_lambda(
                "java/util/function/Consumer".to_string(),
                "accept".to_string(),
                "$megu/builtin".to_string(),
                "prefix_consumer".to_string(),
                "(Ljava/lang/Object;)V".to_string(),
                true,
                vec![prefix, consumer],
            )?;
            push!(WideValue::Ref(h));
        }
        // --- Read-only Thread.currentThread & single-thread ReentrantLock ---
        RuntimeStdOp::ThreadCurrentThread => {
            let h = arena.alloc(ArenaPayload::ThreadToken {
                name: "Server thread".to_string(),
                id: 1,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::ThreadGetName => {
            let th = pop_ref_handle!("Thread.getName null");
            let name = match arena.get(th) {
                Some(ArenaPayload::ThreadToken { name, .. }) => name.clone(),
                _ => "Server thread".to_string(),
            };
            push!(WideValue::Str(name));
        }
        RuntimeStdOp::ThreadGetId => {
            let th = pop_ref_handle!("Thread.getId null");
            let id = match arena.get(th) {
                Some(ArenaPayload::ThreadToken { id, .. }) => *id,
                _ => 1,
            };
            push!(WideValue::Long(id));
        }
        RuntimeStdOp::ThreadIsAlive => {
            let _th = pop_ref_handle!("Thread.isAlive null");
            push!(WideValue::Int(1));
        }
        RuntimeStdOp::ThreadIsInterrupted | RuntimeStdOp::ThreadIsDaemon => {
            let _th = pop_ref_handle!("Thread query null");
            push!(WideValue::Int(0));
        }
        RuntimeStdOp::ThreadGetPriority => {
            let _th = pop_ref_handle!("Thread.getPriority null");
            push!(WideValue::Int(5));
        }
        RuntimeStdOp::LockLock => {
            let lh = pop_ref_handle!("Lock.lock null");
            if let Some(ArenaPayload::ReentrantLock { hold_count, .. }) = arena.get_mut(lh) {
                *hold_count = hold_count.saturating_add(1);
            }
        }
        RuntimeStdOp::LockUnlock => {
            let lh = pop_ref_handle!("Lock.unlock null");
            if let Some(ArenaPayload::ReentrantLock { hold_count, .. }) = arena.get_mut(lh) {
                *hold_count = hold_count.saturating_sub(1);
            }
        }
        RuntimeStdOp::LockTryLock0 => {
            let lh = pop_ref_handle!("Lock.tryLock null");
            if let Some(ArenaPayload::ReentrantLock { hold_count, .. }) = arena.get_mut(lh) {
                *hold_count = hold_count.saturating_add(1);
            }
            push!(WideValue::Int(1));
        }
        RuntimeStdOp::LockIsHeld => {
            let lh = pop_ref_handle!("Lock.isHeld null");
            let held = matches!(
                arena.get(lh),
                Some(ArenaPayload::ReentrantLock { hold_count, .. }) if *hold_count > 0
            );
            push!(WideValue::Int(i32::from(held)));
        }
        RuntimeStdOp::ReadWriteLockView => {
            let lh = pop_ref_handle!("ReadWriteLock view null");
            push!(WideValue::Ref(lh));
        }
        // --- Bounded Throwable / StackTrace / Log4j MessageFactory / Object.clone ---
        RuntimeStdOp::ThrowablePrintStackTrace => {
            let th = pop!();
            let msg = wide_value_to_string(&th, arena);
            arena.record_log(format!("[stderr ERROR] {msg}"));
        }
        RuntimeStdOp::ThrowableGetStackTrace => {
            let _th = pop!();
            let h = arena.alloc_array(
                ArrayKind::Ref,
                Some("java/lang/StackTraceElement".to_string()),
                0,
            )?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::StackTraceElementStr(which) => {
            let _sh = pop_ref_handle!("StackTraceElement query null");
            let s = match which {
                0 => caller.class_name.replace('/', "."),
                1 => caller.name.clone(),
                _ => String::new(),
            };
            push!(WideValue::Str(s));
        }
        RuntimeStdOp::StackTraceElementLine => {
            let _sh = pop_ref_handle!("StackTraceElement.getLineNumber null");
            push!(WideValue::Int(-1));
        }
        RuntimeStdOp::Log4jGetMessageFactory => {
            let _lh = pop_ref_handle!("Logger.getMessageFactory null");
            let h = arena.alloc_const_token(
                "org/apache/logging/log4j/message/MessageFactory",
                "ParameterizedMessageFactory",
            )?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::Log4jNewMessage1 => {
            let arg = pop!();
            let _mf = pop_ref_handle!("MessageFactory.newMessage null");
            let formatted = wide_value_to_string(&arg, arena);
            let h = arena.alloc(ArenaPayload::Log4jMessage { formatted })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::Log4jNewMessageVarargs => {
            let args_v = pop!();
            let pat = wide_value_to_string(&pop!(), arena);
            let _mf = pop_ref_handle!("MessageFactory.newMessage null");
            let mut formatted = pat;
            if let WideValue::Ref(ah) = args_v {
                if let Some(ArenaPayload::Array { elements, .. }) = arena.get(ah) {
                    let rendered: Vec<String> = elements
                        .iter()
                        .map(|e| wide_value_to_string(e, arena))
                        .collect();
                    for r in rendered {
                        if let Some(idx) = formatted.find("{}") {
                            formatted.replace_range(idx..idx + 2, &r);
                        }
                    }
                }
            }
            if formatted.len() > MAX_STRING_LEN {
                formatted.truncate(MAX_STRING_LEN);
            }
            let h = arena.alloc(ArenaPayload::Log4jMessage { formatted })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::Log4jMessageFormatted => {
            let mh = pop_ref_handle!("Message.getFormattedMessage null");
            let s = match arena.get(mh) {
                Some(ArenaPayload::Log4jMessage { formatted }) => formatted.clone(),
                _ => String::new(),
            };
            push!(WideValue::Str(s));
        }
        RuntimeStdOp::ObjectClone => {
            let recv = pop!();
            match recv {
                WideValue::Ref(h) if h != 0 => {
                    let cloned = arena
                        .get(h)
                        .cloned()
                        .ok_or(VmError::TypeMismatch("Object.clone on non-arena ref"))?;
                    let nh = arena.alloc(cloned)?;
                    push!(WideValue::Ref(nh));
                }
                _ => return Err(VmError::TypeMismatch("Object.clone on null")),
            }
        }
        // --- Pure immutable java/awt/Color ---
        RuntimeStdOp::ColorGetRgb => {
            let ch = pop_ref_handle!("Color.getRGB null");
            let argb = match arena.get(ch) {
                Some(ArenaPayload::Color { argb }) => *argb,
                _ => return Err(VmError::TypeMismatch("expected Color")),
            };
            push!(WideValue::Int(argb));
        }
        RuntimeStdOp::ColorGetChannel(idx) => {
            let ch = pop_ref_handle!("Color channel null");
            let argb = match arena.get(ch) {
                Some(ArenaPayload::Color { argb }) => *argb as u32,
                _ => return Err(VmError::TypeMismatch("expected Color")),
            };
            let v = match idx {
                0 => (argb >> 16) & 0xFF,
                1 => (argb >> 8) & 0xFF,
                2 => argb & 0xFF,
                _ => (argb >> 24) & 0xFF,
            };
            push!(WideValue::Int(v as i32));
        }
        RuntimeStdOp::ColorBrighter(brighter) => {
            let ch = pop_ref_handle!("Color brighter/darker null");
            let argb = match arena.get(ch) {
                Some(ArenaPayload::Color { argb }) => *argb as u32,
                _ => return Err(VmError::TypeMismatch("expected Color")),
            };
            let a = (argb >> 24) & 0xFF;
            let mut r = ((argb >> 16) & 0xFF) as f64;
            let mut g = ((argb >> 8) & 0xFF) as f64;
            let mut b = (argb & 0xFF) as f64;
            if brighter {
                let i = 1.0 / 0.3;
                if r == 0.0 && g == 0.0 && b == 0.0 {
                    r = i;
                    g = i;
                    b = i;
                } else {
                    if r > 0.0 && r < i {
                        r = i;
                    }
                    if g > 0.0 && g < i {
                        g = i;
                    }
                    if b > 0.0 && b < i {
                        b = i;
                    }
                    r = (r / 0.7).min(255.0);
                    g = (g / 0.7).min(255.0);
                    b = (b / 0.7).min(255.0);
                }
            } else {
                r = (r * 0.7).max(0.0);
                g = (g * 0.7).max(0.0);
                b = (b * 0.7).max(0.0);
            }
            let next = (a << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
            let nh = arena.alloc(ArenaPayload::Color { argb: next as i32 })?;
            push!(WideValue::Ref(nh));
        }
        RuntimeStdOp::ColorHsbToRgb | RuntimeStdOp::ColorGetHsbColor => {
            let brightness = pop_float!();
            let saturation = pop_float!();
            let hue = pop_float!();
            let rgb = hsb_to_rgb(hue, saturation, brightness);
            if matches!(op, RuntimeStdOp::ColorHsbToRgb) {
                push!(WideValue::Int(rgb));
            } else {
                let nh = arena.alloc(ArenaPayload::Color { argb: rgb })?;
                push!(WideValue::Ref(nh));
            }
        }
        RuntimeStdOp::ColorRgbToHsb => {
            let arr_v = pop!();
            let b = pop_int!().clamp(0, 255) as f32;
            let g = pop_int!().clamp(0, 255) as f32;
            let r = pop_int!().clamp(0, 255) as f32;
            let cmax = r.max(g).max(b);
            let cmin = r.min(g).min(b);
            let bri = cmax / 255.0;
            let sat = if cmax != 0.0 {
                (cmax - cmin) / cmax
            } else {
                0.0
            };
            let hue = if sat == 0.0 {
                0.0
            } else {
                let rc = (cmax - r) / (cmax - cmin);
                let gc = (cmax - g) / (cmax - cmin);
                let bc = (cmax - b) / (cmax - cmin);
                let mut h = if r == cmax {
                    bc - gc
                } else if g == cmax {
                    2.0 + rc - bc
                } else {
                    4.0 + gc - rc
                };
                h /= 6.0;
                if h < 0.0 {
                    h += 1.0;
                }
                h
            };
            let out_h = match arr_v {
                WideValue::Ref(h) if h != 0 => {
                    if let Some(ArenaPayload::Array { elements, .. }) = arena.get_mut(h) {
                        if elements.len() >= 3 {
                            elements[0] = WideValue::Float(hue);
                            elements[1] = WideValue::Float(sat);
                            elements[2] = WideValue::Float(bri);
                        }
                    }
                    h
                }
                _ => arena.alloc(ArenaPayload::Array {
                    kind: ArrayKind::Float,
                    element_class: None,
                    elements: vec![
                        WideValue::Float(hue),
                        WideValue::Float(sat),
                        WideValue::Float(bri),
                    ],
                })?,
            };
            push!(WideValue::Ref(out_h));
        }
        RuntimeStdOp::ColorDecode => {
            let s = match pop!() {
                WideValue::Str(s) => s,
                _ => return Err(VmError::TypeMismatch("Color.decode expected String")),
            };
            let trimmed = s.trim();
            let parsed = if let Some(hex) = trimmed
                .strip_prefix('#')
                .or_else(|| trimmed.strip_prefix("0x"))
                .or_else(|| trimmed.strip_prefix("0X"))
            {
                u32::from_str_radix(hex, 16)
            } else {
                trimmed.parse::<u32>()
            }
            .map_err(|_| VmError::UncaughtException {
                class: "java/lang/NumberFormatException".to_string(),
                message: Some(s),
            })?;
            let nh = arena.alloc(ArenaPayload::Color {
                argb: (0xFF00_0000 | (parsed & 0x00FF_FFFF)) as i32,
            })?;
            push!(WideValue::Ref(nh));
        }
        // --- Pure DecimalFormat / NumberFormat / Date ---
        RuntimeStdOp::NumberFormatGetInstance => {
            let h = arena.alloc(ArenaPayload::DecimalFormat {
                class: "java/text/DecimalFormat",
                pattern: "#,##0.###".to_string(),
                max_fraction_digits: 3,
                min_fraction_digits: 0,
                grouping: true,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::DecimalFormatFormatDouble => {
            let d = pop_double!();
            let fh = pop_ref_handle!("DecimalFormat.format null");
            let (max_f, min_f) = match arena.get(fh) {
                Some(ArenaPayload::DecimalFormat {
                    max_fraction_digits,
                    min_fraction_digits,
                    ..
                }) => (*max_fraction_digits, *min_fraction_digits),
                _ => (3, 0),
            };
            let mut s = format!("{d:.prec$}", prec = max_f.min(12));
            if max_f > min_f && s.contains('.') {
                while s.ends_with('0') {
                    let after_dot = s.split_once('.').map_or(0, |(_, f)| f.len());
                    if after_dot <= min_f {
                        break;
                    }
                    s.pop();
                }
                if s.ends_with('.') {
                    s.pop();
                }
            }
            push!(WideValue::Str(s));
        }
        RuntimeStdOp::DecimalFormatFormatLong => {
            let l = pop_long!();
            let _fh = pop_ref_handle!("DecimalFormat.format null");
            push!(WideValue::Str(l.to_string()));
        }
        RuntimeStdOp::DecimalFormatFormatObj => {
            let obj = pop!();
            let _fh = pop_ref_handle!("Format.format null");
            let s = match obj {
                WideValue::Ref(h) if h != 0 => match arena.get(h) {
                    Some(ArenaPayload::DateVal { millis }) => millis.to_string(),
                    _ => wide_value_to_string(&obj, arena),
                },
                other => wide_value_to_string(&other, arena),
            };
            push!(WideValue::Str(s));
        }
        RuntimeStdOp::DecimalFormatSetInt => {
            let v = pop_int!();
            let fh = pop_ref_handle!("DecimalFormat setter null");
            if let Some(ArenaPayload::DecimalFormat {
                max_fraction_digits,
                ..
            }) = arena.get_mut(fh)
            {
                *max_fraction_digits = v.clamp(0, 12) as usize;
            }
        }
        RuntimeStdOp::DateGetTime => {
            let dh = pop_ref_handle!("Date.getTime null");
            let ms = match arena.get(dh) {
                Some(ArenaPayload::DateVal { millis }) => *millis,
                _ => 0,
            };
            push!(WideValue::Long(ms));
        }
        RuntimeStdOp::DateBeforeAfter(is_before) => {
            let other = pop_ref_handle!("Date before/after other null");
            let dh = pop_ref_handle!("Date before/after null");
            let a = match arena.get(dh) {
                Some(ArenaPayload::DateVal { millis }) => *millis,
                _ => 0,
            };
            let b = match arena.get(other) {
                Some(ArenaPayload::DateVal { millis }) => *millis,
                _ => 0,
            };
            let res = if is_before { a < b } else { a > b };
            push!(WideValue::Int(i32::from(res)));
        }
        RuntimeStdOp::DateCompareTo => {
            let other = pop_ref_handle!("Date.compareTo other null");
            let dh = pop_ref_handle!("Date.compareTo null");
            let a = match arena.get(dh) {
                Some(ArenaPayload::DateVal { millis }) => *millis,
                _ => 0,
            };
            let b = match arena.get(other) {
                Some(ArenaPayload::DateVal { millis }) => *millis,
                _ => 0,
            };
            push!(WideValue::Int(a.cmp(&b) as i32));
        }
        RuntimeStdOp::EnumGetDeclaringClass => {
            let eh = pop_ref_handle!("Enum.getDeclaringClass null");
            let cls = match arena.get(eh) {
                Some(ArenaPayload::EnumInstance { class, .. }) => class.clone(),
                Some(ArenaPayload::Object { class, .. }) => class.clone(),
                Some(ArenaPayload::PoolObject { class, .. }) => class.clone(),
                Some(ArenaPayload::ConstToken { class, .. }) => (*class).to_string(),
                _ => "java/lang/Enum".to_string(),
            };
            let h = arena.intern_class_token(&cls)?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::ModifierBitmask(mask) => {
            let mods = pop_int!();
            push!(WideValue::Int(i32::from((mods & mask) != 0)));
        }
        RuntimeStdOp::ListListIterator0 => {
            let lh = pop_ref_handle!("List.listIterator null");
            let items = extract_collection_items(&WideValue::Ref(lh), arena)?;
            let it = arena.alloc(ArenaPayload::Iterator {
                items,
                index: 0,
                source: Some(lh),
                last_removed: true,
            })?;
            push!(WideValue::Ref(it));
        }
        RuntimeStdOp::ListListIterator1 => {
            let idx = pop_int!();
            let lh = pop_ref_handle!("List.listIterator(I) null");
            let items = extract_collection_items(&WideValue::Ref(lh), arena)?;
            if idx < 0 || (idx as usize) > items.len() {
                return Err(VmError::UncaughtException {
                    class: "java/lang/IndexOutOfBoundsException".to_string(),
                    message: Some(format!("listIterator index {idx} out of bounds")),
                });
            }
            let it = arena.alloc(ArenaPayload::Iterator {
                items,
                index: idx as usize,
                source: Some(lh),
                last_removed: true,
            })?;
            push!(WideValue::Ref(it));
        }
        RuntimeStdOp::JsonParserStatic | RuntimeStdOp::JsonParserInstance => {
            let src = pop!();
            if matches!(op, RuntimeStdOp::JsonParserInstance) {
                let _parser = pop_ref_handle!("JsonParser.parse null");
            }
            let text = match &src {
                WideValue::Str(s) => s.clone(),
                WideValue::Ref(h) if *h != 0 => match arena.get(*h) {
                    Some(ArenaPayload::TextStream { buf, cursor, .. }) => {
                        buf.get(*cursor..).unwrap_or("").to_string()
                    }
                    Some(ArenaPayload::StringBuilder { buf }) => buf.clone(),
                    _ => wide_value_to_string(&src, arena),
                },
                _ => wide_value_to_string(&src, arena),
            };
            let mut pos = 0usize;
            let val = gson_parse_value(text.as_bytes(), &mut pos, arena, 0)?;
            push!(val);
        }
        RuntimeStdOp::UnpooledBuffer0 => {
            let h = arena.alloc(ArenaPayload::ByteBuf {
                class: "io/netty/buffer/ByteBuf",
                bytes: Vec::new(),
                reader_idx: 0,
                writer_idx: 0,
                big_endian: true,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::UnpooledBuffer2 => {
            let _max_cap = pop_int!();
            let cap = pop_int!().clamp(0, MAX_ARENA_ARRAY_LEN as i32) as usize;
            let h = arena.alloc(ArenaPayload::ByteBuf {
                class: "io/netty/buffer/ByteBuf",
                bytes: Vec::with_capacity(cap.min(1024)),
                reader_idx: 0,
                writer_idx: 0,
                big_endian: true,
            })?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::DistIsClient(is_client_method) => {
            let _dist = pop!();
            // Megu Tier-2 always executes on dedicated server (`Dist.DEDICATED_SERVER`).
            push!(WideValue::Int(i32::from(!is_client_method)));
        }
        // --- Wave 2 structural intrinsics ---
        RuntimeStdOp::ListAddAllAt => {
            let src = pop!();
            let idx = pop_int!();
            let lh = pop_ref_handle!("List.addAll(I, Coll) null");
            let added = extract_collection_items(&src, arena)?;
            let changed = !added.is_empty();
            match arena.get_mut(lh) {
                Some(ArenaPayload::List { items, .. }) => {
                    if idx < 0 || (idx as usize) > items.len() {
                        return Err(VmError::UncaughtException {
                            class: "java/lang/IndexOutOfBoundsException".to_string(),
                            message: Some(format!("List.addAll index {idx} out of bounds")),
                        });
                    }
                    if items.len() + added.len() > MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::LimitExceeded("List.addAll collection cap"));
                    }
                    let pos = idx as usize;
                    items.splice(pos..pos, added);
                }
                _ => return Err(VmError::TypeMismatch("List.addAll expected List")),
            }
            push!(WideValue::Int(i32::from(changed)));
        }
        RuntimeStdOp::StringBuilderSubOp(sub) => match sub {
            0 => {
                // append(CharSequence, int start, int end)
                let end = pop_int!();
                let start = pop_int!();
                let cs = pop!();
                let sh = pop_ref_handle!("StringBuilder.append(CS,II) null");
                let text = extract_char_sequence(&cs, arena)?;
                let chars: Vec<char> = text.chars().collect();
                if start < 0 || end < start || (end as usize) > chars.len() {
                    return Err(VmError::UncaughtException {
                        class: "java/lang/IndexOutOfBoundsException".to_string(),
                        message: Some(format!("append range [{start}, {end})")),
                    });
                }
                let slice: String = chars[start as usize..end as usize].iter().collect();
                if let Some(ArenaPayload::StringBuilder { buf }) = arena.get_mut(sh) {
                    if buf.len() + slice.len() > MAX_STRING_LEN {
                        return Err(VmError::StringTooLong {
                            len: buf.len() + slice.len(),
                            max: MAX_STRING_LEN,
                        });
                    }
                    buf.push_str(&slice);
                }
                push!(WideValue::Ref(sh));
            }
            1 => {
                // append(char[])
                let arr_h = pop_ref_handle!("StringBuilder.append([C) null");
                let sh = pop_ref_handle!("StringBuilder null");
                let s: String = match arena.get(arr_h) {
                    Some(ArenaPayload::Array { elements, .. }) => elements
                        .iter()
                        .map(|v| match v {
                            WideValue::Int(c) => char::from_u32(*c as u32).unwrap_or('\u{FFFD}'),
                            _ => '\0',
                        })
                        .collect(),
                    _ => return Err(VmError::TypeMismatch("expected char[]")),
                };
                if let Some(ArenaPayload::StringBuilder { buf }) = arena.get_mut(sh) {
                    if buf.len() + s.len() > MAX_STRING_LEN {
                        return Err(VmError::StringTooLong {
                            len: buf.len() + s.len(),
                            max: MAX_STRING_LEN,
                        });
                    }
                    buf.push_str(&s);
                }
                push!(WideValue::Ref(sh));
            }
            2 => {
                // append(char[], int offset, int len)
                let len = pop_int!();
                let off = pop_int!();
                let arr_h = pop_ref_handle!("StringBuilder.append([CII) null");
                let sh = pop_ref_handle!("StringBuilder null");
                let s: String = match arena.get(arr_h) {
                    Some(ArenaPayload::Array { elements, .. }) => {
                        if off < 0 || len < 0 || (off as usize) + (len as usize) > elements.len() {
                            return Err(VmError::UncaughtException {
                                class: "java/lang/IndexOutOfBoundsException".to_string(),
                                message: Some(format!("append([C,{off},{len})")),
                            });
                        }
                        elements[off as usize..(off + len) as usize]
                            .iter()
                            .map(|v| match v {
                                WideValue::Int(c) => {
                                    char::from_u32(*c as u32).unwrap_or('\u{FFFD}')
                                }
                                _ => '\0',
                            })
                            .collect()
                    }
                    _ => return Err(VmError::TypeMismatch("expected char[]")),
                };
                if let Some(ArenaPayload::StringBuilder { buf }) = arena.get_mut(sh) {
                    if buf.len() + s.len() > MAX_STRING_LEN {
                        return Err(VmError::StringTooLong {
                            len: buf.len() + s.len(),
                            max: MAX_STRING_LEN,
                        });
                    }
                    buf.push_str(&s);
                }
                push!(WideValue::Ref(sh));
            }
            3 => {
                // delete(int start, int end)
                let end = pop_int!();
                let start = pop_int!();
                let sh = pop_ref_handle!("StringBuilder.delete null");
                if let Some(ArenaPayload::StringBuilder { buf }) = arena.get_mut(sh) {
                    let mut chars: Vec<char> = buf.chars().collect();
                    let s = start.max(0) as usize;
                    let e = (end.max(0) as usize).min(chars.len());
                    if s > chars.len() || s > e {
                        return Err(VmError::UncaughtException {
                            class: "java/lang/StringIndexOutOfBoundsException".to_string(),
                            message: Some(format!("delete({start},{end})")),
                        });
                    }
                    chars.drain(s..e);
                    *buf = chars.into_iter().collect();
                }
                push!(WideValue::Ref(sh));
            }
            4 => {
                // deleteCharAt(int index)
                let idx = pop_int!();
                let sh = pop_ref_handle!("StringBuilder.deleteCharAt null");
                if let Some(ArenaPayload::StringBuilder { buf }) = arena.get_mut(sh) {
                    let mut chars: Vec<char> = buf.chars().collect();
                    if idx < 0 || (idx as usize) >= chars.len() {
                        return Err(VmError::UncaughtException {
                            class: "java/lang/StringIndexOutOfBoundsException".to_string(),
                            message: Some(format!("deleteCharAt({idx})")),
                        });
                    }
                    chars.remove(idx as usize);
                    *buf = chars.into_iter().collect();
                }
                push!(WideValue::Ref(sh));
            }
            5 => {
                // replace(int start, int end, String)
                let rep = wide_value_to_string(&pop!(), arena);
                let end = pop_int!();
                let start = pop_int!();
                let sh = pop_ref_handle!("StringBuilder.replace null");
                if let Some(ArenaPayload::StringBuilder { buf }) = arena.get_mut(sh) {
                    let mut chars: Vec<char> = buf.chars().collect();
                    let s = start.max(0) as usize;
                    let e = (end.max(0) as usize).min(chars.len());
                    if s > chars.len() || s > e {
                        return Err(VmError::UncaughtException {
                            class: "java/lang/StringIndexOutOfBoundsException".to_string(),
                            message: Some(format!("replace({start},{end})")),
                        });
                    }
                    chars.splice(s..e, rep.chars());
                    let next: String = chars.into_iter().collect();
                    if next.len() > MAX_STRING_LEN {
                        return Err(VmError::StringTooLong {
                            len: next.len(),
                            max: MAX_STRING_LEN,
                        });
                    }
                    *buf = next;
                }
                push!(WideValue::Ref(sh));
            }
            6 => {
                // insert(int offset, val)
                let val = pop!();
                let off = pop_int!();
                let sh = pop_ref_handle!("StringBuilder.insert null");
                let text = wide_value_to_string(&val, arena);
                if let Some(ArenaPayload::StringBuilder { buf }) = arena.get_mut(sh) {
                    let mut chars: Vec<char> = buf.chars().collect();
                    if off < 0 || (off as usize) > chars.len() {
                        return Err(VmError::UncaughtException {
                            class: "java/lang/StringIndexOutOfBoundsException".to_string(),
                            message: Some(format!("insert({off})")),
                        });
                    }
                    let pos = off as usize;
                    chars.splice(pos..pos, text.chars());
                    let next: String = chars.into_iter().collect();
                    if next.len() > MAX_STRING_LEN {
                        return Err(VmError::StringTooLong {
                            len: next.len(),
                            max: MAX_STRING_LEN,
                        });
                    }
                    *buf = next;
                }
                push!(WideValue::Ref(sh));
            }
            7 => {
                // reverse()
                let sh = pop_ref_handle!("StringBuilder.reverse null");
                if let Some(ArenaPayload::StringBuilder { buf }) = arena.get_mut(sh) {
                    *buf = buf.chars().rev().collect();
                }
                push!(WideValue::Ref(sh));
            }
            8 => {
                // charAt(int)
                let idx = pop_int!();
                let sh = pop_ref_handle!("StringBuilder.charAt null");
                let ch = match arena.get(sh) {
                    Some(ArenaPayload::StringBuilder { buf }) => buf
                        .chars()
                        .nth(idx.max(0) as usize)
                        .ok_or_else(|| VmError::UncaughtException {
                            class: "java/lang/StringIndexOutOfBoundsException".to_string(),
                            message: Some(format!("charAt({idx})")),
                        })? as i32,
                    _ => return Err(VmError::TypeMismatch("expected StringBuilder")),
                };
                push!(WideValue::Int(ch));
            }
            9 => {
                // substring(int)
                let start = pop_int!();
                let sh = pop_ref_handle!("StringBuilder.substring null");
                let sub_s: String = match arena.get(sh) {
                    Some(ArenaPayload::StringBuilder { buf }) => {
                        let chars: Vec<char> = buf.chars().collect();
                        if start < 0 || (start as usize) > chars.len() {
                            return Err(VmError::UncaughtException {
                                class: "java/lang/StringIndexOutOfBoundsException".to_string(),
                                message: Some(format!("substring({start})")),
                            });
                        }
                        chars[start as usize..].iter().collect()
                    }
                    _ => return Err(VmError::TypeMismatch("expected StringBuilder")),
                };
                push!(WideValue::Str(sub_s));
            }
            10 => {
                // substring(int, int)
                let end = pop_int!();
                let start = pop_int!();
                let sh = pop_ref_handle!("StringBuilder.substring(II) null");
                let sub_s: String = match arena.get(sh) {
                    Some(ArenaPayload::StringBuilder { buf }) => {
                        let chars: Vec<char> = buf.chars().collect();
                        if start < 0 || end < start || (end as usize) > chars.len() {
                            return Err(VmError::UncaughtException {
                                class: "java/lang/StringIndexOutOfBoundsException".to_string(),
                                message: Some(format!("substring({start},{end})")),
                            });
                        }
                        chars[start as usize..end as usize].iter().collect()
                    }
                    _ => return Err(VmError::TypeMismatch("expected StringBuilder")),
                };
                push!(WideValue::Str(sub_s));
            }
            11 | 12 => {
                // indexOf / lastIndexOf
                let needle = wide_value_to_string(&pop!(), arena);
                let sh = pop_ref_handle!("StringBuilder.indexOf null");
                let idx = match arena.get(sh) {
                    Some(ArenaPayload::StringBuilder { buf }) => {
                        let byte_pos = if sub == 11 {
                            buf.find(&needle)
                        } else {
                            buf.rfind(&needle)
                        };
                        byte_pos.map_or(-1, |bp| buf[..bp].chars().count() as i32)
                    }
                    _ => return Err(VmError::TypeMismatch("expected StringBuilder")),
                };
                push!(WideValue::Int(idx));
            }
            13 => {
                // appendCodePoint(int)
                let cp = pop_int!();
                let sh = pop_ref_handle!("StringBuilder.appendCodePoint null");
                let ch = char::from_u32(cp as u32).ok_or_else(|| VmError::UncaughtException {
                    class: "java/lang/IllegalArgumentException".to_string(),
                    message: Some(format!("invalid code point {cp}")),
                })?;
                if let Some(ArenaPayload::StringBuilder { buf }) = arena.get_mut(sh) {
                    if buf.len() + ch.len_utf8() > MAX_STRING_LEN {
                        return Err(VmError::StringTooLong {
                            len: buf.len() + ch.len_utf8(),
                            max: MAX_STRING_LEN,
                        });
                    }
                    buf.push(ch);
                }
                push!(WideValue::Ref(sh));
            }
            14 => {
                // setCharAt(int, char)V
                let ch_i = pop_int!();
                let idx = pop_int!();
                let sh = pop_ref_handle!("StringBuilder.setCharAt null");
                let ch = char::from_u32(ch_i as u32).unwrap_or('\u{FFFD}');
                if let Some(ArenaPayload::StringBuilder { buf }) = arena.get_mut(sh) {
                    let mut chars: Vec<char> = buf.chars().collect();
                    if idx < 0 || (idx as usize) >= chars.len() {
                        return Err(VmError::UncaughtException {
                            class: "java/lang/StringIndexOutOfBoundsException".to_string(),
                            message: Some(format!("setCharAt({idx})")),
                        });
                    }
                    chars[idx as usize] = ch;
                    *buf = chars.into_iter().collect();
                }
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::LoggerLogN(n) => {
            let mut parts: Vec<String> = Vec::with_capacity(usize::from(n));
            for _ in 0..usize::from(n).saturating_sub(1) {
                let v = pop!();
                parts.push(wide_value_to_string(&v, arena));
            }
            let _logger = pop!();
            parts.reverse();
            arena.record_log(parts.join(" "));
        }
        RuntimeStdOp::LoggerIsEnabledArg(enabled) => {
            let _arg = pop!();
            let _logger = pop!();
            push!(WideValue::Int(i32::from(enabled)));
        }
        RuntimeStdOp::RoundingModeOp(which) => {
            const MODES: [&str; 8] = [
                "UP",
                "DOWN",
                "CEILING",
                "FLOOR",
                "HALF_UP",
                "HALF_DOWN",
                "HALF_EVEN",
                "UNNECESSARY",
            ];
            match which {
                0 => {
                    let s = wide_value_to_string(&pop!(), arena);
                    let mode = MODES.iter().copied().find(|m| *m == s).ok_or_else(|| {
                        VmError::UncaughtException {
                            class: "java/lang/IllegalArgumentException".to_string(),
                            message: Some(format!("Unknown RoundingMode {s}")),
                        }
                    })?;
                    let h = arena.alloc_const_token("java/math/RoundingMode", mode)?;
                    push!(WideValue::Ref(h));
                }
                1 => {
                    let idx = pop_int!();
                    let mode = MODES.get(idx as usize).copied().ok_or_else(|| {
                        VmError::UncaughtException {
                            class: "java/lang/IllegalArgumentException".to_string(),
                            message: Some(format!("Invalid RoundingMode ordinal {idx}")),
                        }
                    })?;
                    let h = arena.alloc_const_token("java/math/RoundingMode", mode)?;
                    push!(WideValue::Ref(h));
                }
                2 => {
                    let mut elems = Vec::with_capacity(MODES.len());
                    for m in MODES {
                        let h = arena.alloc_const_token("java/math/RoundingMode", m)?;
                        elems.push(WideValue::Ref(h));
                    }
                    let ah = arena.alloc(ArenaPayload::Array {
                        kind: ArrayKind::Ref,
                        element_class: Some("java/math/RoundingMode".to_string()),
                        elements: elems,
                    })?;
                    push!(WideValue::Ref(ah));
                }
                3 => {
                    let mh = pop_ref_handle!("RoundingMode.ordinal null");
                    let tag = match arena.get(mh) {
                        Some(ArenaPayload::ConstToken { tag, .. }) => *tag,
                        _ => "HALF_UP",
                    };
                    let ord = MODES.iter().position(|m| *m == tag).unwrap_or(4) as i32;
                    push!(WideValue::Int(ord));
                }
                _ => {
                    let mh = pop_ref_handle!("RoundingMode.name null");
                    let tag = match arena.get(mh) {
                        Some(ArenaPayload::ConstToken { tag, .. }) => *tag,
                        _ => "HALF_UP",
                    };
                    push!(WideValue::Str(tag.to_string()));
                }
            }
        }
        RuntimeStdOp::StreamReduce3 => {
            let _combiner = pop!();
            let accum_fn = pop!();
            let mut acc = pop!();
            let sh = pop_ref_handle!("Stream.reduce(3) null");
            let items = take_stream_items(sh, arena)?;
            for item in items {
                acc = invoke_arena_lambda(
                    &accum_fn,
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
        RuntimeStdOp::PrimStreamOptOp(which) => {
            let sh = pop_ref_handle!("PrimStream min/max/average null");
            let opt_val: Option<WideValue> = match which {
                0..=2 => {
                    let items = take_int_stream_items(sh, arena)?;
                    if items.is_empty() {
                        None
                    } else if which == 0 {
                        items.into_iter().min().map(WideValue::Int)
                    } else if which == 1 {
                        items.into_iter().max().map(WideValue::Int)
                    } else {
                        let sum: f64 = items.iter().map(|&v| f64::from(v)).sum();
                        Some(WideValue::Double(sum / (items.len() as f64)))
                    }
                }
                3..=5 => {
                    let items = match arena.get_mut(sh) {
                        Some(ArenaPayload::LongStream { items, consumed }) if !*consumed => {
                            *consumed = true;
                            std::mem::take(items)
                        }
                        _ => return Err(VmError::TypeMismatch("LongStream consumed or invalid")),
                    };
                    if items.is_empty() {
                        None
                    } else if which == 3 {
                        items.into_iter().min().map(WideValue::Long)
                    } else if which == 4 {
                        items.into_iter().max().map(WideValue::Long)
                    } else {
                        let sum: f64 = items.iter().map(|&v| v as f64).sum();
                        Some(WideValue::Double(sum / (items.len() as f64)))
                    }
                }
                _ => {
                    let items = match arena.get_mut(sh) {
                        Some(ArenaPayload::DoubleStream { items, consumed }) if !*consumed => {
                            *consumed = true;
                            std::mem::take(items)
                        }
                        _ => return Err(VmError::TypeMismatch("DoubleStream consumed or invalid")),
                    };
                    if items.is_empty() {
                        None
                    } else if which == 6 {
                        items
                            .into_iter()
                            .min_by(|a, b| a.total_cmp(b))
                            .map(WideValue::Double)
                    } else if which == 7 {
                        items
                            .into_iter()
                            .max_by(|a, b| a.total_cmp(b))
                            .map(WideValue::Double)
                    } else {
                        let sum: f64 = items.iter().copied().sum();
                        Some(WideValue::Double(sum / (items.len() as f64)))
                    }
                }
            };
            let h = arena.alloc_optional(opt_val)?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::PrimOptOp(which) => match which {
            0 | 1 => {
                let oh = pop_ref_handle!("Optional* isPresent/isEmpty null");
                let present = matches!(
                    arena.get(oh),
                    Some(ArenaPayload::Optional { value: Some(_) })
                );
                push!(WideValue::Int(i32::from(if which == 0 {
                    present
                } else {
                    !present
                })));
            }
            2 => {
                let oh = pop_ref_handle!("OptionalInt.getAsInt null");
                match arena.get(oh) {
                    Some(ArenaPayload::Optional {
                        value: Some(WideValue::Int(v)),
                    }) => push!(WideValue::Int(*v)),
                    _ => {
                        return Err(VmError::UncaughtException {
                            class: "java/util/NoSuchElementException".to_string(),
                            message: Some("OptionalInt empty".to_string()),
                        })
                    }
                }
            }
            3 => {
                let oh = pop_ref_handle!("OptionalLong.getAsLong null");
                match arena.get(oh) {
                    Some(ArenaPayload::Optional {
                        value: Some(WideValue::Long(v)),
                    }) => push!(WideValue::Long(*v)),
                    _ => {
                        return Err(VmError::UncaughtException {
                            class: "java/util/NoSuchElementException".to_string(),
                            message: Some("OptionalLong empty".to_string()),
                        })
                    }
                }
            }
            4 => {
                let oh = pop_ref_handle!("OptionalDouble.getAsDouble null");
                match arena.get(oh) {
                    Some(ArenaPayload::Optional {
                        value: Some(WideValue::Double(v)),
                    }) => push!(WideValue::Double(*v)),
                    _ => {
                        return Err(VmError::UncaughtException {
                            class: "java/util/NoSuchElementException".to_string(),
                            message: Some("OptionalDouble empty".to_string()),
                        })
                    }
                }
            }
            5 => {
                let def = pop_int!();
                let oh = pop_ref_handle!("OptionalInt.orElse null");
                let v = match arena.get(oh) {
                    Some(ArenaPayload::Optional {
                        value: Some(WideValue::Int(x)),
                    }) => *x,
                    _ => def,
                };
                push!(WideValue::Int(v));
            }
            6 => {
                let def = pop_long!();
                let oh = pop_ref_handle!("OptionalLong.orElse null");
                let v = match arena.get(oh) {
                    Some(ArenaPayload::Optional {
                        value: Some(WideValue::Long(x)),
                    }) => *x,
                    _ => def,
                };
                push!(WideValue::Long(v));
            }
            7 => {
                let def = pop_double!();
                let oh = pop_ref_handle!("OptionalDouble.orElse null");
                let v = match arena.get(oh) {
                    Some(ArenaPayload::Optional {
                        value: Some(WideValue::Double(x)),
                    }) => *x,
                    _ => def,
                };
                push!(WideValue::Double(v));
            }
            8 => {
                let consumer = pop!();
                let oh = pop_ref_handle!("Optional*.ifPresent null");
                let val = match arena.get(oh) {
                    Some(ArenaPayload::Optional { value }) => value.clone(),
                    _ => None,
                };
                if let Some(v) = val {
                    let _ = invoke_arena_lambda(
                        &consumer,
                        None,
                        &[v],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?;
                }
            }
            9 => {
                let h = arena.alloc_optional(None)?;
                push!(WideValue::Ref(h));
            }
            10 => {
                let v = pop_int!();
                let h = arena.alloc_optional(Some(WideValue::Int(v)))?;
                push!(WideValue::Ref(h));
            }
            11 => {
                let v = pop_long!();
                let h = arena.alloc_optional(Some(WideValue::Long(v)))?;
                push!(WideValue::Ref(h));
            }
            _ => {
                let v = pop_double!();
                let h = arena.alloc_optional(Some(WideValue::Double(v)))?;
                push!(WideValue::Ref(h));
            }
        },
        RuntimeStdOp::ThreadGetStackTrace => {
            let _thr = pop!();
            let h = arena.alloc_array(
                ArrayKind::Ref,
                Some("java/lang/StackTraceElement".to_string()),
                0,
            )?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::ClassGetClassLoader => {
            let _cls = pop_ref_handle!("Class.getClassLoader null");
            // Opaque closed-pool ClassLoader token; all methods on java/lang/ClassLoader
            // remain 100% hard-forbidden. Only ServiceLoader.load(Class, ClassLoader)
            // and constant Class.forName(const, Z, ClassLoader) accept it.
            let h = arena.alloc_const_token("java/lang/ClassLoader", "$megu_closed_pool")?;
            push!(WideValue::Ref(h));
        }
        RuntimeStdOp::ClassMetaInt(which) => {
            let ch = pop_ref_handle!("Class metadata query null");
            let cls = match arena.get(ch) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => return Err(VmError::TypeMismatch("expected ClassToken")),
            };
            let res = match which {
                0 => 0x0001, // ACC_PUBLIC deterministic default
                1 => i32::from(
                    shim_surface()
                        .class(&cls)
                        .and_then(|r| r.super_class.as_deref())
                        == Some("java/lang/Record"),
                ),
                2 => i32::from(
                    cls.rsplit_once('$')
                        .is_some_and(|(_, tail)| !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit())),
                ),
                3 => 0,
                4 => i32::from(cls.contains('$')),
                5 => i32::from(cls.contains("$$Lambda")),
                _ => 0,
            };
            push!(WideValue::Int(res));
        }
        RuntimeStdOp::ClassGetDeclaringClass => {
            let ch = pop_ref_handle!("Class.getDeclaringClass null");
            let cls = match arena.get(ch) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => return Err(VmError::TypeMismatch("expected ClassToken")),
            };
            if let Some((outer, _)) = cls.rsplit_once('$') {
                let h = arena.intern_class_token(outer)?;
                push!(WideValue::Ref(h));
            } else {
                push!(WideValue::Ref(0));
            }
        }
        RuntimeStdOp::ServiceLoaderLoad2 => {
            let _loader = pop!();
            let cls_h = pop_ref_handle!("ServiceLoader.load(Class, ClassLoader) null");
            let service_cls = match arena.get(cls_h) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => return Err(VmError::TypeMismatch("ServiceLoader.load expected Class")),
            };
            let closure = arena.active_closure.clone();
            let mut instances: Vec<u32> = Vec::new();
            if let Some(closure) = closure {
                if let Some(providers) = closure.service_providers.get(&service_cls) {
                    if depth + 1 > MAX_LAMBDA_CALL_DEPTH {
                        return Err(VmError::CallDepthExceeded {
                            depth: depth + 1,
                            max: MAX_LAMBDA_CALL_DEPTH,
                        });
                    }
                    for impl_cls in providers {
                        if closure.tier3_clinit_owners.contains(impl_cls) {
                            return Err(VmError::Tier3DispatchFallback {
                                class: impl_cls.clone(),
                                method: "<clinit>".to_string(),
                                descriptor: "()V".to_string(),
                            });
                        }
                        let init_key = (
                            impl_cls.clone(),
                            "<init>".to_string(),
                            "()V".to_string(),
                        );
                        let init_method = match closure.methods.get(&init_key) {
                            Some(m) => m.clone(),
                            None if closure.unverified_overrides.contains(&init_key) => {
                                return Err(VmError::Tier3DispatchFallback {
                                    class: impl_cls.clone(),
                                    method: "<init>".to_string(),
                                    descriptor: "()V".to_string(),
                                });
                            }
                            None => {
                                return Err(VmError::MethodNotFound(format!(
                                    "{impl_cls}.<init>()V"
                                )));
                            }
                        };
                        let obj_h = arena.alloc(ArenaPayload::PoolObject {
                            class: impl_cls.clone(),
                            fields: BTreeMap::new(),
                        })?;
                        let _ = execute_verified_wide_inner(
                            &init_method,
                            &[WideValue::Ref(obj_h)],
                            host,
                            fuel,
                            executed,
                            arena,
                            depth + 1,
                        )?;
                        instances.push(obj_h);
                    }
                }
            }
            let sl_h = arena.alloc(ArenaPayload::ServiceLoader {
                service: service_cls,
                instances,
            })?;
            push!(WideValue::Ref(sl_h));
        }
        RuntimeStdOp::ValidateCheck(which) => match which {
            0 | 1 => {
                if which == 1 {
                    let _args = pop!();
                    let _fmt = pop!();
                }
                let val = pop!();
                if matches!(val, WideValue::Ref(0)) {
                    return Err(VmError::UncaughtException {
                        class: "java/lang/NullPointerException".to_string(),
                        message: Some("Validate.notNull failed".to_string()),
                    });
                }
                push!(val);
            }
            2 | 3 | 4 | 9 | 10 => {
                if matches!(which, 3 | 4 | 10) {
                    let _arg = pop!();
                    let _fmt = pop!();
                }
                let cond = pop_int!();
                if cond == 0 {
                    let exc = if matches!(which, 9 | 10) {
                        "java/lang/IllegalStateException"
                    } else {
                        "java/lang/IllegalArgumentException"
                    };
                    return Err(VmError::UncaughtException {
                        class: exc.to_string(),
                        message: Some("Validate check failed".to_string()),
                    });
                }
            }
            5..=8 => {
                if matches!(which, 6 | 8) {
                    let _args = pop!();
                    let _fmt = pop!();
                }
                let val = pop!();
                if matches!(val, WideValue::Ref(0)) {
                    return Err(VmError::UncaughtException {
                        class: "java/lang/NullPointerException".to_string(),
                        message: Some("Validate.notEmpty/notBlank null".to_string()),
                    });
                }
                let is_empty = match &val {
                    WideValue::Str(s) => {
                        if matches!(which, 7 | 8) {
                            s.trim().is_empty()
                        } else {
                            s.is_empty()
                        }
                    }
                    WideValue::Ref(h) => match arena.get(*h) {
                        Some(ArenaPayload::List { items, .. })
                        | Some(ArenaPayload::Set { items, .. }) => items.is_empty(),
                        Some(ArenaPayload::Map { entries, .. }) => entries.is_empty(),
                        Some(ArenaPayload::Array { elements, .. }) => elements.is_empty(),
                        Some(ArenaPayload::StringBuilder { buf }) => {
                            if matches!(which, 7 | 8) {
                                buf.trim().is_empty()
                            } else {
                                buf.is_empty()
                            }
                        }
                        _ => false,
                    },
                    _ => false,
                };
                if is_empty {
                    return Err(VmError::UncaughtException {
                        class: "java/lang/IllegalArgumentException".to_string(),
                        message: Some("Validate.notEmpty/notBlank empty".to_string()),
                    });
                }
                push!(val);
            }
            11 => {
                let _val = pop!();
                let _end = pop!();
                let _start = pop!();
            }
            12 => {
                let d = pop_double!();
                if !d.is_finite() {
                    return Err(VmError::UncaughtException {
                        class: "java/lang/IllegalArgumentException".to_string(),
                        message: Some("Validate.finite failed".to_string()),
                    });
                }
            }
            13 => {
                let d = pop_double!();
                if d.is_nan() {
                    return Err(VmError::UncaughtException {
                        class: "java/lang/IllegalArgumentException".to_string(),
                        message: Some("Validate.notNaN failed".to_string()),
                    });
                }
            }
            14 => {
                let val = pop!();
                if matches!(val, WideValue::Ref(0)) {
                    return Err(VmError::UncaughtException {
                        class: "java/lang/NullPointerException".to_string(),
                        message: Some("Validate.noNullElements null".to_string()),
                    });
                }
                push!(val);
            }
            _ => {
                let idx = pop_int!();
                let val = pop!();
                if idx < 0 {
                    return Err(VmError::UncaughtException {
                        class: "java/lang/IndexOutOfBoundsException".to_string(),
                        message: Some(format!("Validate.validIndex {idx}")),
                    });
                }
                push!(val);
            }
        },
        RuntimeStdOp::OshiTupleGet(idx) => {
            let th = pop_ref_handle!("oshi Tuple get null");
            let v = match arena.get(th) {
                Some(ArenaPayload::Tuple { items, .. }) => {
                    items.get(usize::from(idx)).cloned().unwrap_or(WideValue::Ref(0))
                }
                _ => return Err(VmError::TypeMismatch("expected oshi Tuple")),
            };
            push!(v);
        }
        RuntimeStdOp::CalendarOp(which) => match which {
            0..=2 => {
                for _ in 0..usize::from(which) {
                    let _ = pop!();
                }
                let h = arena.alloc(ArenaPayload::CalendarVal {
                    millis: 0,
                    tz: "UTC".to_string(),
                })?;
                push!(WideValue::Ref(h));
            }
            3 => {
                // Calendar.get(int field) — deterministic UTC epoch calendar
                let field = pop_int!();
                let ch = pop_ref_handle!("Calendar.get null");
                let millis = match arena.get(ch) {
                    Some(ArenaPayload::CalendarVal { millis, .. }) => *millis,
                    _ => 0,
                };
                let secs = millis.div_euclid(1000);
                let ms = millis.rem_euclid(1000) as i32;
                let days = secs.div_euclid(86_400);
                let tod = secs.rem_euclid(86_400);
                let hour = (tod / 3600) as i32;
                let min = ((tod % 3600) / 60) as i32;
                let sec = (tod % 60) as i32;
                // Civil date from Unix days (Howard Hinnant algorithm)
                let z = days + 719_468;
                let era = z.div_euclid(146_097);
                let doe = (z - era * 146_097) as u64;
                let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
                let mut y = (yoe as i64) + era * 400;
                let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
                let mp = (5 * doy + 2) / 153;
                let d = (doy - (153 * mp + 2) / 5 + 1) as i32;
                let m = if mp < 10 { mp + 3 } else { mp - 9 } as i32;
                if m <= 2 {
                    y += 1;
                }
                let val = match field {
                    1 => y as i32,         // YEAR
                    2 => m - 1,            // MONTH (0-based)
                    5 => d,                // DAY_OF_MONTH
                    7 => ((days + 4).rem_euclid(7) + 1) as i32, // DAY_OF_WEEK (Sun=1)
                    10 => hour % 12,       // HOUR
                    11 => hour,            // HOUR_OF_DAY
                    12 => min,             // MINUTE
                    13 => sec,             // SECOND
                    14 => ms,              // MILLISECOND
                    _ => 0,
                };
                push!(WideValue::Int(val));
            }
            4 => {
                let _val = pop_int!();
                let _field = pop_int!();
                let _ch = pop_ref_handle!("Calendar.set(II) null");
            }
            5 => {
                let _day = pop_int!();
                let _month = pop_int!();
                let _year = pop_int!();
                let _ch = pop_ref_handle!("Calendar.set(III) null");
            }
            6 => {
                let ms = pop_long!();
                let ch = pop_ref_handle!("Calendar.setTimeInMillis null");
                if let Some(ArenaPayload::CalendarVal { millis, .. }) = arena.get_mut(ch) {
                    *millis = ms;
                }
            }
            7 => {
                let ch = pop_ref_handle!("Calendar.getTimeInMillis null");
                let ms = match arena.get(ch) {
                    Some(ArenaPayload::CalendarVal { millis, .. }) => *millis,
                    _ => 0,
                };
                push!(WideValue::Long(ms));
            }
            8 => {
                let ch = pop_ref_handle!("Calendar.getTime null");
                let ms = match arena.get(ch) {
                    Some(ArenaPayload::CalendarVal { millis, .. }) => *millis,
                    _ => 0,
                };
                let dh = arena.alloc(ArenaPayload::DateVal { millis: ms })?;
                push!(WideValue::Ref(dh));
            }
            9 => {
                let dh = pop_ref_handle!("Calendar.setTime null");
                let ch = pop_ref_handle!("Calendar.setTime recv null");
                let ms = match arena.get(dh) {
                    Some(ArenaPayload::DateVal { millis }) => *millis,
                    _ => 0,
                };
                if let Some(ArenaPayload::CalendarVal { millis, .. }) = arena.get_mut(ch) {
                    *millis = ms;
                }
            }
            10 => {
                let h = arena.alloc_const_token("java/util/TimeZone", "UTC")?;
                push!(WideValue::Ref(h));
            }
            11 => {
                let _id = pop!();
                let h = arena.alloc_const_token("java/util/TimeZone", "UTC")?;
                push!(WideValue::Ref(h));
            }
            _ => {
                let th = pop_ref_handle!("TimeZone.getID null");
                let id = match arena.get(th) {
                    Some(ArenaPayload::ConstToken { tag, .. }) => (*tag).to_string(),
                    _ => "UTC".to_string(),
                };
                push!(WideValue::Str(id));
            }
        },
        RuntimeStdOp::InMemStreamOp(which) => match which {
            0 => {
                // close() / flush() — no-op on hook-local arena buffer
                let _s = pop!();
            }
            1 => {
                // read()I
                let sh = pop_ref_handle!("stream.read() null");
                let out = match arena.get_mut(sh) {
                    Some(ArenaPayload::ByteBuf {
                        bytes,
                        reader_idx,
                        writer_idx,
                        ..
                    }) => {
                        let lim = (*writer_idx).min(bytes.len());
                        if *reader_idx >= lim {
                            -1
                        } else {
                            let b = i32::from(bytes[*reader_idx]);
                            *reader_idx += 1;
                            b
                        }
                    }
                    Some(ArenaPayload::TextStream { buf, cursor, .. }) => {
                        if let Some(ch) = buf.get(*cursor..).and_then(|s| s.chars().next()) {
                            *cursor += ch.len_utf8();
                            ch as i32
                        } else {
                            -1
                        }
                    }
                    _ => -1,
                };
                push!(WideValue::Int(out));
            }
            2 | 3 => {
                // read([B)I or read([BII)I
                let (off, req_len) = if which == 3 {
                    let l = pop_int!().max(0) as usize;
                    let o = pop_int!().max(0) as usize;
                    (o, Some(l))
                } else {
                    (0, None)
                };
                let arr_h = pop_ref_handle!("InputStream.read([B) null");
                let sh = pop_ref_handle!("InputStream null");
                let cap = match arena.get(arr_h) {
                    Some(ArenaPayload::Array { elements, .. }) => elements.len(),
                    _ => return Err(VmError::TypeMismatch("expected byte[]")),
                };
                let want = req_len.unwrap_or(cap.saturating_sub(off)).min(cap.saturating_sub(off));
                let chunk: Vec<u8> = match arena.get_mut(sh) {
                    Some(ArenaPayload::ByteBuf {
                        bytes,
                        reader_idx,
                        writer_idx,
                        ..
                    }) => {
                        let lim = (*writer_idx).min(bytes.len());
                        let avail = lim.saturating_sub(*reader_idx);
                        let n = avail.min(want);
                        let slice = bytes[*reader_idx..*reader_idx + n].to_vec();
                        *reader_idx += n;
                        slice
                    }
                    _ => Vec::new(),
                };
                if chunk.is_empty() && want > 0 {
                    push!(WideValue::Int(-1));
                } else {
                    if let Some(ArenaPayload::Array { elements, .. }) = arena.get_mut(arr_h) {
                        for (i, b) in chunk.iter().enumerate() {
                            if off + i < elements.len() {
                                elements[off + i] = WideValue::Int(i32::from(*b as i8));
                            }
                        }
                    }
                    push!(WideValue::Int(chunk.len() as i32));
                }
            }
            4 | 5 => {
                // read([C)I or read([CII)I
                let (off, req_len) = if which == 5 {
                    let l = pop_int!().max(0) as usize;
                    let o = pop_int!().max(0) as usize;
                    (o, Some(l))
                } else {
                    (0, None)
                };
                let arr_h = pop_ref_handle!("Reader.read([C) null");
                let sh = pop_ref_handle!("Reader null");
                let cap = match arena.get(arr_h) {
                    Some(ArenaPayload::Array { elements, .. }) => elements.len(),
                    _ => return Err(VmError::TypeMismatch("expected char[]")),
                };
                let want = req_len.unwrap_or(cap.saturating_sub(off)).min(cap.saturating_sub(off));
                let chunk: Vec<char> = match arena.get_mut(sh) {
                    Some(ArenaPayload::TextStream { buf, cursor, .. }) => {
                        let mut out = Vec::new();
                        while out.len() < want {
                            if let Some(ch) = buf.get(*cursor..).and_then(|s| s.chars().next()) {
                                *cursor += ch.len_utf8();
                                out.push(ch);
                            } else {
                                break;
                            }
                        }
                        out
                    }
                    _ => Vec::new(),
                };
                if chunk.is_empty() && want > 0 {
                    push!(WideValue::Int(-1));
                } else {
                    if let Some(ArenaPayload::Array { elements, .. }) = arena.get_mut(arr_h) {
                        for (i, ch) in chunk.iter().enumerate() {
                            if off + i < elements.len() {
                                elements[off + i] = WideValue::Int(*ch as i32);
                            }
                        }
                    }
                    push!(WideValue::Int(chunk.len() as i32));
                }
            }
            6 => {
                // BufferedReader.readLine()
                let sh = pop_ref_handle!("BufferedReader.readLine null");
                let line: Option<String> = match arena.get_mut(sh) {
                    Some(ArenaPayload::TextStream { buf, cursor, .. }) => {
                        if *cursor >= buf.len() {
                            None
                        } else {
                            let rest = &buf[*cursor..];
                            if let Some(nl) = rest.find('\n') {
                                let raw = &rest[..nl];
                                *cursor += nl + 1;
                                Some(raw.strip_suffix('\r').unwrap_or(raw).to_string())
                            } else {
                                *cursor = buf.len();
                                Some(rest.to_string())
                            }
                        }
                    }
                    _ => None,
                };
                match line {
                    Some(s) => push!(WideValue::Str(s)),
                    None => push!(WideValue::Ref(0)),
                }
            }
            7 => {
                // InputStream.readAllBytes()[B
                let sh = pop_ref_handle!("InputStream.readAllBytes null");
                let data: Vec<u8> = match arena.get_mut(sh) {
                    Some(ArenaPayload::ByteBuf {
                        bytes,
                        reader_idx,
                        writer_idx,
                        ..
                    }) => {
                        let lim = (*writer_idx).min(bytes.len());
                        let out = bytes[(*reader_idx).min(lim)..lim].to_vec();
                        *reader_idx = lim;
                        out
                    }
                    _ => Vec::new(),
                };
                let ah = arena.alloc(ArenaPayload::Array {
                    kind: ArrayKind::Byte,
                    element_class: None,
                    elements: data
                        .into_iter()
                        .take(MAX_ARENA_ARRAY_LEN)
                        .map(|b| WideValue::Int(i32::from(b as i8)))
                        .collect(),
                })?;
                push!(WideValue::Ref(ah));
            }
            8 => {
                // available()I
                let sh = pop_ref_handle!("InputStream.available null");
                let avail = match arena.get(sh) {
                    Some(ArenaPayload::ByteBuf {
                        bytes,
                        reader_idx,
                        writer_idx,
                        ..
                    }) => (*writer_idx).min(bytes.len()).saturating_sub(*reader_idx) as i32,
                    _ => 0,
                };
                push!(WideValue::Int(avail));
            }
            9 => {
                // Reader.ready()Z
                let sh = pop_ref_handle!("Reader.ready null");
                let ready = match arena.get(sh) {
                    Some(ArenaPayload::TextStream { buf, cursor, .. }) => *cursor < buf.len(),
                    _ => false,
                };
                push!(WideValue::Int(i32::from(ready)));
            }
            10 => {
                // write(int)V
                let v = pop_int!();
                let sh = pop_ref_handle!("stream.write(I) null");
                match arena.get_mut(sh) {
                    Some(ArenaPayload::ByteBuf {
                        bytes, writer_idx, ..
                    }) => {
                        if bytes.len() < MAX_ARENA_ARRAY_LEN {
                            bytes.push((v & 0xFF) as u8);
                            *writer_idx = bytes.len();
                        }
                    }
                    Some(ArenaPayload::TextStream { buf, .. }) if buf.len() < MAX_STRING_LEN => {
                        buf.push(char::from_u32(v as u32).unwrap_or('\u{FFFD}'));
                    }
                    _ => {}
                }
            }
            11 | 12 => {
                // write([B)V or write([BII)V
                let (off, req_len) = if which == 12 {
                    let l = pop_int!().max(0) as usize;
                    let o = pop_int!().max(0) as usize;
                    (o, Some(l))
                } else {
                    (0, None)
                };
                let arr_h = pop_ref_handle!("OutputStream.write([B) null");
                let sh = pop_ref_handle!("OutputStream null");
                let slice: Vec<u8> = match arena.get(arr_h) {
                    Some(ArenaPayload::Array { elements, .. }) => {
                        let end = req_len
                            .map_or(elements.len(), |l| (off + l).min(elements.len()));
                        elements[off.min(end)..end]
                            .iter()
                            .map(|v| match v {
                                WideValue::Int(b) => (*b & 0xFF) as u8,
                                _ => 0,
                            })
                            .collect()
                    }
                    _ => return Err(VmError::TypeMismatch("expected byte[]")),
                };
                if let Some(ArenaPayload::ByteBuf {
                    bytes, writer_idx, ..
                }) = arena.get_mut(sh)
                {
                    if bytes.len() + slice.len() > MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::LimitExceeded("OutputStream buffer cap"));
                    }
                    bytes.extend_from_slice(&slice);
                    *writer_idx = bytes.len();
                } else if let Some(ArenaPayload::TextStream { buf, .. }) = arena.get_mut(sh) {
                    let text = String::from_utf8_lossy(&slice);
                    if buf.len() + text.len() <= MAX_STRING_LEN {
                        buf.push_str(&text);
                    }
                }
            }
            13 | 14 => {
                // write(String)V or write(String, int, int)V
                let (off, req_len) = if which == 14 {
                    let l = pop_int!().max(0) as usize;
                    let o = pop_int!().max(0) as usize;
                    (o, Some(l))
                } else {
                    (0, None)
                };
                let text = wide_value_to_string(&pop!(), arena);
                let sh = pop_ref_handle!("Writer.write(String) null");
                let slice: String = if let Some(l) = req_len {
                    text.chars().skip(off).take(l).collect()
                } else {
                    text
                };
                if let Some(ArenaPayload::TextStream { buf, .. }) = arena.get_mut(sh) {
                    if buf.len() + slice.len() > MAX_STRING_LEN {
                        return Err(VmError::StringTooLong {
                            len: buf.len() + slice.len(),
                            max: MAX_STRING_LEN,
                        });
                    }
                    buf.push_str(&slice);
                }
            }
            15 | 16 => {
                // write([C)V or write([CII)V
                let (off, req_len) = if which == 16 {
                    let l = pop_int!().max(0) as usize;
                    let o = pop_int!().max(0) as usize;
                    (o, Some(l))
                } else {
                    (0, None)
                };
                let arr_h = pop_ref_handle!("Writer.write([C) null");
                let sh = pop_ref_handle!("Writer null");
                let slice: String = match arena.get(arr_h) {
                    Some(ArenaPayload::Array { elements, .. }) => {
                        let end = req_len
                            .map_or(elements.len(), |l| (off + l).min(elements.len()));
                        elements[off.min(end)..end]
                            .iter()
                            .map(|v| match v {
                                WideValue::Int(c) => {
                                    char::from_u32(*c as u32).unwrap_or('\u{FFFD}')
                                }
                                _ => '\0',
                            })
                            .collect()
                    }
                    _ => return Err(VmError::TypeMismatch("expected char[]")),
                };
                if let Some(ArenaPayload::TextStream { buf, .. }) = arena.get_mut(sh) {
                    if buf.len() + slice.len() <= MAX_STRING_LEN {
                        buf.push_str(&slice);
                    }
                }
            }
            17 | 18 => {
                // newLine() / println()
                let sh = pop_ref_handle!("Writer.newLine/println null");
                match arena.get_mut(sh) {
                    Some(ArenaPayload::TextStream { buf, .. }) => {
                        if buf.len() < MAX_STRING_LEN {
                            buf.push('\n');
                        }
                    }
                    Some(ArenaPayload::ConstToken { .. }) => {
                        arena.record_log(String::new());
                    }
                    _ => {}
                }
            }
            19 | 20 => {
                // print/println(1 arg or cat-2 arg)
                let val = pop!();
                let sh = pop_ref_handle!("PrintWriter/PrintStream.print null");
                let text = wide_value_to_string(&val, arena);
                match arena.get_mut(sh) {
                    Some(ArenaPayload::TextStream { buf, .. }) => {
                        if buf.len() + text.len() <= MAX_STRING_LEN {
                            buf.push_str(&text);
                        }
                    }
                    Some(ArenaPayload::ConstToken { .. }) => {
                        arena.record_log(text);
                    }
                    _ => {}
                }
            }
            21 => {
                // Writer.append(CharSequence | char) -> Writer
                let val = pop!();
                let sh = pop_ref_handle!("Writer.append null");
                let text = match &val {
                    WideValue::Int(c) => char::from_u32(*c as u32)
                        .unwrap_or('\u{FFFD}')
                        .to_string(),
                    _ => wide_value_to_string(&val, arena),
                };
                if let Some(ArenaPayload::TextStream { buf, .. }) = arena.get_mut(sh) {
                    if buf.len() + text.len() <= MAX_STRING_LEN {
                        buf.push_str(&text);
                    }
                }
                push!(WideValue::Ref(sh));
            }
            22 => {
                // StringWriter.toString() / ByteArrayOutputStream.toString()
                let sh = pop_ref_handle!("stream.toString null");
                let s = match arena.get(sh) {
                    Some(ArenaPayload::TextStream { buf, .. }) => buf.clone(),
                    Some(ArenaPayload::StringBuilder { buf }) => buf.clone(),
                    Some(ArenaPayload::ByteBuf {
                        bytes, writer_idx, ..
                    }) => {
                        let end = (*writer_idx).min(bytes.len());
                        String::from_utf8_lossy(&bytes[..end]).into_owned()
                    }
                    _ => String::new(),
                };
                push!(WideValue::Str(s));
            }
            23 => {
                // skip(J)J
                let n = pop_long!().max(0) as usize;
                let sh = pop_ref_handle!("stream.skip null");
                let skipped = match arena.get_mut(sh) {
                    Some(ArenaPayload::ByteBuf {
                        bytes,
                        reader_idx,
                        writer_idx,
                        ..
                    }) => {
                        let lim = (*writer_idx).min(bytes.len());
                        let s = lim.saturating_sub(*reader_idx).min(n);
                        *reader_idx += s;
                        s as i64
                    }
                    Some(ArenaPayload::TextStream { buf, cursor, .. }) => {
                        let mut count = 0i64;
                        while (count as usize) < n {
                            if let Some(ch) = buf.get(*cursor..).and_then(|s| s.chars().next()) {
                                *cursor += ch.len_utf8();
                                count += 1;
                            } else {
                                break;
                            }
                        }
                        count
                    }
                    _ => 0,
                };
                push!(WideValue::Long(skipped));
            }
            24 => {
                // InputStream.transferTo(OutputStream)J
                let dst_h = pop_ref_handle!("transferTo dst null");
                let src_h = pop_ref_handle!("transferTo src null");
                let data: Vec<u8> = match arena.get_mut(src_h) {
                    Some(ArenaPayload::ByteBuf {
                        bytes,
                        reader_idx,
                        writer_idx,
                        ..
                    }) => {
                        let lim = (*writer_idx).min(bytes.len());
                        let out = bytes[(*reader_idx).min(lim)..lim].to_vec();
                        *reader_idx = lim;
                        out
                    }
                    _ => Vec::new(),
                };
                let count = data.len() as i64;
                if let Some(ArenaPayload::ByteBuf {
                    bytes, writer_idx, ..
                }) = arena.get_mut(dst_h)
                {
                    if bytes.len() + data.len() > MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::LimitExceeded("transferTo buffer cap"));
                    }
                    bytes.extend_from_slice(&data);
                    *writer_idx = bytes.len();
                }
                push!(WideValue::Long(count));
            }
            25 => {
                // BufferedReader.lines() -> Stream<String>
                let sh = pop_ref_handle!("BufferedReader.lines null");
                let lines: Vec<WideValue> = match arena.get_mut(sh) {
                    Some(ArenaPayload::TextStream { buf, cursor, .. }) => {
                        let rest = buf.get(*cursor..).unwrap_or("");
                        let out = rest
                            .lines()
                            .take(MAX_ARENA_ARRAY_LEN)
                            .map(|l| WideValue::Str(l.to_string()))
                            .collect();
                        *cursor = buf.len();
                        out
                    }
                    _ => Vec::new(),
                };
                let st_h = arena.alloc(ArenaPayload::Stream {
                    items: lines,
                    consumed: false,
                })?;
                push!(WideValue::Ref(st_h));
            }
            26 => {
                let _cs = pop_ref_handle!("Charset.newDecoder/Encoder null");
                let h = arena.alloc_const_token("java/nio/charset/CharsetDecoder", "UTF-8")?;
                push!(WideValue::Ref(h));
            }
            27 => {
                let _act = pop!();
                let dh = pop_ref_handle!("CharsetDecoder.on* null");
                push!(WideValue::Ref(dh));
            }
            28 => {
                let bh = pop_ref_handle!("CharsetDecoder.decode null");
                let _dh = pop_ref_handle!("CharsetDecoder null");
                let text = match arena.get(bh) {
                    Some(ArenaPayload::ByteBuf {
                        bytes,
                        reader_idx,
                        writer_idx,
                        ..
                    }) => {
                        let start = (*reader_idx).min(bytes.len());
                        let end = (*writer_idx).min(bytes.len()).max(start);
                        String::from_utf8_lossy(&bytes[start..end]).into_owned()
                    }
                    _ => String::new(),
                };
                let ch = arena.alloc(ArenaPayload::StringBuilder { buf: text })?;
                push!(WideValue::Ref(ch));
            }
            _ => {
                // PrintWriter/PrintStream printf/format
                let _args = pop!();
                let fmt = wide_value_to_string(&pop!(), arena);
                let sh = pop_ref_handle!("PrintWriter.printf null");
                match arena.get_mut(sh) {
                    Some(ArenaPayload::TextStream { buf, .. }) => {
                        if buf.len() + fmt.len() <= MAX_STRING_LEN {
                            buf.push_str(&fmt);
                        }
                    }
                    Some(ArenaPayload::ConstToken { .. }) => {
                        arena.record_log(fmt);
                    }
                    _ => {}
                }
                push!(WideValue::Ref(sh));
            }
        },
        _ => {
            return super::execute_runtime_std_op_intrinsics::execute_runtime_std_op_intrinsics(
                op, stack, slots, max_stack, caller, host, fuel, executed, arena, depth,
            );
        }
    }
    Ok(())
}
