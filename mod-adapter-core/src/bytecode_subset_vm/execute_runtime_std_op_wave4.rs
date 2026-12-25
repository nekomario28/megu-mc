// SPDX-License-Identifier: LGPL-3.0-or-later
#![allow(unused_macros)]
//! Runtime-standard opcode execution, part 4: collection mutation, list iterators,
//! Optional/Stream/DateTimeFormatter, and the Wave 4B tail.

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_runtime_std_op_wave4(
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
        // --- Wave 4B: Optional.or(Supplier), Stream.builder/generate, DateTimeFormatter ---
        RuntimeStdOp::OptionalOr => {
            let supplier = pop!();
            let oh = pop_ref_handle!("Optional.or null");
            let present = match arena.get(oh) {
                Some(ArenaPayload::Optional { value }) => value.is_some(),
                _ => return Err(VmError::TypeMismatch("expected Optional")),
            };
            if present {
                push!(WideValue::Ref(oh));
            } else {
                let res = invoke_arena_lambda(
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
                push!(res);
            }
        }
        RuntimeStdOp::StreamWave4Op(which) => match which {
            0 => {
                // Stream.builder()
                let bh = arena.alloc(ArenaPayload::StreamBuilder {
                    items: Vec::new(),
                    built: false,
                })?;
                push!(WideValue::Ref(bh));
            }
            1 | 2 => {
                // Stream$Builder.add(Object)Builder / accept(Object)V
                let item = pop!();
                let bh = pop_ref_handle!("Stream$Builder null");
                match arena.get_mut(bh) {
                    Some(ArenaPayload::StreamBuilder { items, built }) => {
                        if *built {
                            return Err(VmError::UncaughtException {
                                class: "java/lang/IllegalStateException".to_string(),
                                message: Some("Stream.Builder already built".to_string()),
                            });
                        }
                        if items.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("Stream.Builder cap"));
                        }
                        items.push(item);
                    }
                    _ => return Err(VmError::TypeMismatch("expected Stream$Builder")),
                }
                if which == 1 {
                    push!(WideValue::Ref(bh));
                }
            }
            3 => {
                // Stream$Builder.build()Stream
                let bh = pop_ref_handle!("Stream$Builder.build null");
                let items = match arena.get_mut(bh) {
                    Some(ArenaPayload::StreamBuilder { items, built }) => {
                        if *built {
                            return Err(VmError::UncaughtException {
                                class: "java/lang/IllegalStateException".to_string(),
                                message: Some("Stream.Builder already built".to_string()),
                            });
                        }
                        *built = true;
                        std::mem::take(items)
                    }
                    _ => return Err(VmError::TypeMismatch("expected Stream$Builder")),
                };
                let sh = arena.alloc_stream(items)?;
                push!(WideValue::Ref(sh));
            }
            4 => {
                // Stream.generate(Supplier) -> bounded eager evaluation capped at 64 items
                let supplier = pop!();
                let mut items = Vec::with_capacity(64);
                for _ in 0..64 {
                    let v = invoke_arena_lambda(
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
                    items.push(v);
                }
                let sh = arena.alloc_stream(items)?;
                push!(WideValue::Ref(sh));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::DateTimeFormatterOp(which) => match which {
            0 | 1 => {
                if which == 1 {
                    let _locale = pop!();
                }
                let pattern = wide_value_to_string(&pop!(), arena);
                let fh = arena.alloc(ArenaPayload::DateTimeFormatter { pattern })?;
                push!(WideValue::Ref(fh));
            }
            2 => {
                let temporal = pop!();
                let _fh = pop_ref_handle!("DateTimeFormatter.format null");
                push!(WideValue::Str(wide_value_to_string(&temporal, arena)));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::ObfReflGetPrivateValue => {
            let field_name = wide_value_to_string(&pop!(), arena);
            let instance = pop!();
            let _cls = pop!();
            let out = match instance {
                WideValue::Ref(h) if h != 0 => {
                    if let Some(v) = arena.host_field_overlays.get(&(h, field_name.clone())) {
                        v.clone()
                    } else if is_arena_handle(h) {
                        match arena.get(h) {
                            Some(ArenaPayload::PoolObject { fields, .. }) => fields
                                .get(field_name.as_str())
                                .cloned()
                                .unwrap_or(WideValue::Ref(0)),
                            _ => WideValue::Ref(0),
                        }
                    } else {
                        WideValue::Ref(0)
                    }
                }
                _ => WideValue::Ref(0),
            };
            push!(out);
        }
        RuntimeStdOp::ObfReflSetPrivateValue => {
            let field_name = wide_value_to_string(&pop!(), arena);
            let value = pop!();
            let instance = pop!();
            let _cls = pop!();
            if let WideValue::Ref(h) = instance {
                if h != 0 {
                    if is_arena_handle(h) {
                        if let Some(ArenaPayload::PoolObject { fields, .. }) = arena.get_mut(h) {
                            if !fields.contains_key(field_name.as_str()) && fields.len() >= 128 {
                                return Err(VmError::ArenaExhausted("pool object field cap"));
                            }
                            fields.insert(field_name, value);
                        } else {
                            let key = (h, field_name);
                            if !arena.host_field_overlays.contains_key(&key)
                                && arena.host_field_overlays.len() >= 256
                            {
                                return Err(VmError::ArenaExhausted(
                                    "host field overlay cap (256)",
                                ));
                            }
                            arena.host_field_overlays.insert(key, value);
                        }
                    } else {
                        let key = (h, field_name);
                        if !arena.host_field_overlays.contains_key(&key)
                            && arena.host_field_overlays.len() >= 256
                        {
                            return Err(VmError::ArenaExhausted("host field overlay cap (256)"));
                        }
                        arena.host_field_overlays.insert(key, value);
                    }
                }
            }
        }
        RuntimeStdOp::ServiceLoaderStreamOp(which) => match which {
            0 => {
                let lh = pop_ref_handle!("ServiceLoader.stream null");
                let inst_handles = match arena.get(lh) {
                    Some(ArenaPayload::ServiceLoader { instances, .. }) => instances.clone(),
                    _ => Vec::new(),
                };
                let mut items = Vec::with_capacity(inst_handles.len());
                for inst_h in inst_handles {
                    let impl_class = arena
                        .get(inst_h)
                        .and_then(|p| p.class().map(str::to_string))
                        .unwrap_or_else(|| "java/lang/Object".to_string());
                    let ph = arena.alloc(ArenaPayload::ServiceProvider {
                        class: impl_class,
                        instance: inst_h,
                    })?;
                    items.push(WideValue::Ref(ph));
                }
                let sh = arena.alloc_stream(items)?;
                push!(WideValue::Ref(sh));
            }
            1 => {
                let ph = pop_ref_handle!("ServiceLoader$Provider.get null");
                let inst_h = match arena.get(ph) {
                    Some(ArenaPayload::ServiceProvider { instance, .. }) => *instance,
                    _ => {
                        return Err(VmError::TypeMismatch(
                            "ServiceLoader$Provider.get on non-provider",
                        ));
                    }
                };
                push!(WideValue::Ref(inst_h));
            }
            2 => {
                let ph = pop_ref_handle!("ServiceLoader$Provider.type null");
                let impl_class = match arena.get(ph) {
                    Some(ArenaPayload::ServiceProvider { class, .. }) => class.clone(),
                    _ => {
                        return Err(VmError::TypeMismatch(
                            "ServiceLoader$Provider.type on non-provider",
                        ));
                    }
                };
                let th = arena.intern_class_token(&impl_class)?;
                push!(WideValue::Ref(th));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::ClassAnnotationOp(which) => {
            let ann_cls_h = pop_ref_handle!("Class.getAnnotation null annotation class");
            let target_cls_h = pop_ref_handle!("Class.getAnnotation null target class");
            let ann_cls = match arena.get(ann_cls_h) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => String::new(),
            };
            let target_cls = match arena.get(target_cls_h) {
                Some(ArenaPayload::ClassToken { class }) => class.clone(),
                _ => String::new(),
            };
            let found = arena.active_closure.as_ref().and_then(|c| {
                c.class_annotations
                    .get(target_cls.as_str())
                    .and_then(|m| m.get(ann_cls.as_str()))
                    .cloned()
            });
            if which == 0 {
                push!(WideValue::Int(i32::from(found.is_some())));
            } else if which == 3 || which == 4 {
                let mut elems = Vec::new();
                if let Some(values) = found {
                    let ph = arena.alloc(ArenaPayload::AnnotationProxy {
                        annotation_class: ann_cls.clone(),
                        values,
                    })?;
                    elems.push(WideValue::Ref(ph));
                }
                let ah = arena.alloc(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    element_class: Some(ann_cls),
                    elements: elems,
                })?;
                push!(WideValue::Ref(ah));
            } else if let Some(values) = found {
                let ph = arena.alloc(ArenaPayload::AnnotationProxy {
                    annotation_class: ann_cls,
                    values,
                })?;
                push!(WideValue::Ref(ph));
            } else {
                push!(WideValue::Ref(0));
            }
        }
        RuntimeStdOp::UriOp(which) => match which {
            0 => {
                let raw = wide_value_to_string(&pop!(), arena);
                let uh = arena.alloc(ArenaPayload::UriValue { raw })?;
                push!(WideValue::Ref(uh));
            }
            1..=14 => {
                let uh = pop_ref_handle!("URI method on null");
                let raw = match arena.get(uh) {
                    Some(ArenaPayload::UriValue { raw }) => raw.clone(),
                    _ => String::new(),
                };
                let parts = split_rfc3986_uri(&raw);
                match which {
                    1 => push!(opt_str_to_wide(parts.scheme)),
                    2 => push!(opt_str_to_wide(parts.host)),
                    3 => push!(WideValue::Int(parts.port)),
                    4 | 5 => push!(WideValue::Str(parts.path)),
                    6 | 7 => push!(opt_str_to_wide(parts.query)),
                    8 => push!(opt_str_to_wide(parts.fragment)),
                    9 => push!(WideValue::Str(parts.ssp)),
                    10 => push!(opt_str_to_wide(parts.authority)),
                    11 => push!(WideValue::Int(i32::from(parts.scheme.is_some()))),
                    12 => push!(WideValue::Int(i32::from(
                        parts.scheme.is_some() && !parts.ssp.starts_with('/')
                    ))),
                    13 => {
                        let norm_path = normalize_posix_path(&parts.path);
                        let mut rebuilt = String::new();
                        if let Some(s) = parts.scheme {
                            rebuilt.push_str(&s);
                            rebuilt.push(':');
                        }
                        if let Some(a) = parts.authority {
                            rebuilt.push_str("//");
                            rebuilt.push_str(&a);
                        }
                        rebuilt.push_str(&norm_path);
                        if let Some(q) = parts.query {
                            rebuilt.push('?');
                            rebuilt.push_str(&q);
                        }
                        if let Some(f) = parts.fragment {
                            rebuilt.push('#');
                            rebuilt.push_str(&f);
                        }
                        let nh = arena.alloc(ArenaPayload::UriValue { raw: rebuilt })?;
                        push!(WideValue::Ref(nh));
                    }
                    14 => push!(WideValue::Str(raw)),
                    _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
                }
            }
            15 => {
                let arg = pop!();
                let uh = pop_ref_handle!("URI.resolve null");
                let base_raw = match arena.get(uh) {
                    Some(ArenaPayload::UriValue { raw }) => raw.clone(),
                    _ => String::new(),
                };
                let child_raw = wide_value_to_string(&arg, arena);
                let child = split_rfc3986_uri(&child_raw);
                let resolved = if child.scheme.is_some() {
                    child_raw
                } else {
                    let base = split_rfc3986_uri(&base_raw);
                    let mut out = String::new();
                    if let Some(s) = base.scheme {
                        out.push_str(&s);
                        out.push(':');
                    }
                    if let Some(a) = base.authority {
                        out.push_str("//");
                        out.push_str(&a);
                    }
                    let combined = if child.path.starts_with('/') {
                        child.path
                    } else {
                        let prefix = match base.path.rfind('/') {
                            Some(i) => &base.path[..=i],
                            None => "",
                        };
                        format!("{prefix}{}", child.path)
                    };
                    out.push_str(&normalize_posix_path(&combined));
                    if let Some(q) = child.query {
                        out.push('?');
                        out.push_str(&q);
                    }
                    if let Some(f) = child.fragment {
                        out.push('#');
                        out.push_str(&f);
                    }
                    out
                };
                let nh = arena.alloc(ArenaPayload::UriValue { raw: resolved })?;
                push!(WideValue::Ref(nh));
            }
            16 => {
                let arg = pop!();
                let uh = pop_ref_handle!("URI.relativize null");
                let base_raw = match arena.get(uh) {
                    Some(ArenaPayload::UriValue { raw }) => raw.clone(),
                    _ => String::new(),
                };
                let other_raw = wide_value_to_string(&arg, arena);
                let rel = other_raw
                    .strip_prefix(&base_raw)
                    .map(|r| r.trim_start_matches('/').to_string())
                    .unwrap_or(other_raw);
                let nh = arena.alloc(ArenaPayload::UriValue { raw: rel })?;
                push!(WideValue::Ref(nh));
            }
            17 => {
                let arg = pop!();
                let uh = pop_ref_handle!("URI.compareTo null");
                let a = match arena.get(uh) {
                    Some(ArenaPayload::UriValue { raw }) => raw.clone(),
                    _ => String::new(),
                };
                let b = wide_value_to_string(&arg, arena);
                push!(WideValue::Int(match a.cmp(&b) {
                    std::cmp::Ordering::Less => -1,
                    std::cmp::Ordering::Equal => 0,
                    std::cmp::Ordering::Greater => 1,
                }));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::AsmTypeOp(which) => match which {
            0 => {
                let ch = pop_ref_handle!("Type.getType(Class) null");
                let cls = match arena.get(ch) {
                    Some(ArenaPayload::ClassToken { class }) => class.clone(),
                    _ => "java/lang/Object".to_string(),
                };
                let descriptor = internal_to_asm_descriptor(&cls);
                let th = arena.alloc(ArenaPayload::AsmType { descriptor })?;
                push!(WideValue::Ref(th));
            }
            1 => {
                let descriptor = wide_value_to_string(&pop!(), arena);
                let th = arena.alloc(ArenaPayload::AsmType { descriptor })?;
                push!(WideValue::Ref(th));
            }
            2 => {
                let internal = wide_value_to_string(&pop!(), arena);
                let descriptor = if internal.starts_with('[') {
                    internal
                } else {
                    format!("L{internal};")
                };
                let th = arena.alloc(ArenaPayload::AsmType { descriptor })?;
                push!(WideValue::Ref(th));
            }
            3 => {
                let ch = pop_ref_handle!("Type.getInternalName(Class) null");
                let cls = match arena.get(ch) {
                    Some(ArenaPayload::ClassToken { class }) => class.clone(),
                    _ => "java/lang/Object".to_string(),
                };
                push!(WideValue::Str(cls));
            }
            4 => {
                let ch = pop_ref_handle!("Type.getDescriptor(Class) null");
                let cls = match arena.get(ch) {
                    Some(ArenaPayload::ClassToken { class }) => class.clone(),
                    _ => "java/lang/Object".to_string(),
                };
                push!(WideValue::Str(internal_to_asm_descriptor(&cls)));
            }
            5..=13 => {
                let v = pop!();
                let desc = match &v {
                    WideValue::Str(s) => s.clone(),
                    WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
                        Some(ArenaPayload::AsmType { descriptor }) => descriptor.clone(),
                        _ => String::new(),
                    },
                    _ => String::new(),
                };
                match which {
                    5 => {
                        let internal = desc
                            .strip_prefix('L')
                            .and_then(|s| s.strip_suffix(';'))
                            .unwrap_or(&desc)
                            .to_string();
                        push!(WideValue::Str(internal));
                    }
                    6 => push!(WideValue::Str(desc)),
                    7 => push!(WideValue::Str(asm_descriptor_to_class_name(&desc))),
                    8 => push!(WideValue::Int(asm_descriptor_sort(&desc))),
                    9 => push!(WideValue::Int(match desc.as_str() {
                        "V" => 0,
                        "J" | "D" => 2,
                        _ => 1,
                    })),
                    10 => {
                        let dims = desc.bytes().take_while(|&b| b == b'[').count() as i32;
                        push!(WideValue::Int(dims));
                    }
                    11 => {
                        let elem = desc.trim_start_matches('[').to_string();
                        let th = arena.alloc(ArenaPayload::AsmType { descriptor: elem })?;
                        push!(WideValue::Ref(th));
                    }
                    12 => {
                        let ret = desc
                            .rsplit_once(')')
                            .map(|(_, r)| r.to_string())
                            .unwrap_or_else(|| "V".to_string());
                        let th = arena.alloc(ArenaPayload::AsmType { descriptor: ret })?;
                        push!(WideValue::Ref(th));
                    }
                    13 => {
                        let arg_descs = split_asm_method_arg_descriptors(&desc);
                        let mut elems = Vec::with_capacity(arg_descs.len());
                        for ad in arg_descs {
                            let th = arena.alloc(ArenaPayload::AsmType { descriptor: ad })?;
                            elems.push(WideValue::Ref(th));
                        }
                        let ah = arena.alloc(ArenaPayload::Array {
                            kind: ArrayKind::Ref,
                            element_class: Some("org/objectweb/asm/Type".to_string()),
                            elements: elems,
                        })?;
                        push!(WideValue::Ref(ah));
                    }
                    _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
                }
            }
            14 => {
                let args_val = pop!();
                let ret_val = pop!();
                let ret_desc = wide_value_to_string(&ret_val, arena);
                let mut out = String::from("(");
                if let WideValue::Ref(ah) = args_val {
                    if let Some(ArenaPayload::Array { elements, .. }) = arena.get(ah).cloned() {
                        for e in elements {
                            out.push_str(&wide_value_to_string(&e, arena));
                        }
                    }
                }
                out.push(')');
                out.push_str(&ret_desc);
                push!(WideValue::Str(out));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::ResourceBundleOp(which) => match which {
            0..=2 => {
                if which == 2 {
                    let _loader = pop!();
                }
                let locale_tag = if which >= 1 {
                    let lv = pop!();
                    match lv {
                        WideValue::Ref(h) if is_arena_handle(h) => match arena.get(h) {
                            Some(ArenaPayload::ConstToken { tag, .. }) if *tag != "ROOT" => {
                                Some((*tag).to_string())
                            }
                            _ => None,
                        },
                        _ => None,
                    }
                } else {
                    None
                };
                let base_name = wide_value_to_string(&pop!(), arena);
                let slash_base = base_name.replace('.', "/");
                let mut candidates = Vec::new();
                if let Some(loc) = locale_tag {
                    candidates.push(format!("{slash_base}_{loc}.properties"));
                }
                candidates.push(format!("{slash_base}.properties"));
                let mut entries: Option<BTreeMap<String, String>> = None;
                if let Some(closure) = arena.active_closure.as_ref() {
                    for path in &candidates {
                        if let Some(bytes) = closure.resources.get(path.as_str()) {
                            entries = Some(parse_properties_bytes(bytes));
                            break;
                        }
                    }
                }
                let Some(entries) = entries else {
                    return Err(VmError::UncaughtException {
                        class: "java/util/MissingResourceException".to_string(),
                        message: Some(format!("Can't find bundle for base name {base_name}")),
                    });
                };
                let bh = arena.alloc(ArenaPayload::ResourceBundleVal { base_name, entries })?;
                push!(WideValue::Ref(bh));
            }
            3 | 6 => {
                let key = wide_value_to_string(&pop!(), arena);
                let bh = pop_ref_handle!("ResourceBundle.getString null");
                let val = match arena.get(bh) {
                    Some(ArenaPayload::ResourceBundleVal { entries, .. }) => {
                        entries.get(key.as_str()).cloned()
                    }
                    _ => None,
                };
                match val {
                    Some(s) => push!(WideValue::Str(s)),
                    None => {
                        return Err(VmError::UncaughtException {
                            class: "java/util/MissingResourceException".to_string(),
                            message: Some(format!("Can't find resource for key {key}")),
                        });
                    }
                }
            }
            4 => {
                let key = wide_value_to_string(&pop!(), arena);
                let bh = pop_ref_handle!("ResourceBundle.containsKey null");
                let has = matches!(
                    arena.get(bh),
                    Some(ArenaPayload::ResourceBundleVal { entries, .. }) if entries.contains_key(key.as_str())
                );
                push!(WideValue::Int(i32::from(has)));
            }
            5 => {
                let bh = pop_ref_handle!("ResourceBundle.keySet null");
                let keys: Vec<WideValue> = match arena.get(bh) {
                    Some(ArenaPayload::ResourceBundleVal { entries, .. }) => {
                        entries.keys().cloned().map(WideValue::Str).collect()
                    }
                    _ => Vec::new(),
                };
                let sh = arena.alloc_set("java/util/Set", keys)?;
                push!(WideValue::Ref(sh));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::AtomicDoubleOp(which) => match which {
            0 => {
                let ah = pop_ref_handle!("AtomicDouble.get null");
                let v = match arena.get(ah) {
                    Some(ArenaPayload::AtomicDoubleCell { value }) => *value,
                    _ => 0.0,
                };
                push!(WideValue::Double(v));
            }
            1 => {
                let new_v = match pop!() {
                    WideValue::Double(d) => d,
                    _ => 0.0,
                };
                let ah = pop_ref_handle!("AtomicDouble.set null");
                if let Some(ArenaPayload::AtomicDoubleCell { value }) = arena.get_mut(ah) {
                    *value = new_v;
                }
            }
            2..=4 => {
                let delta = match pop!() {
                    WideValue::Double(d) => d,
                    _ => 0.0,
                };
                let ah = pop_ref_handle!("AtomicDouble update null");
                let out = match arena.get_mut(ah) {
                    Some(ArenaPayload::AtomicDoubleCell { value }) => {
                        let prev = *value;
                        match which {
                            2 => {
                                *value = delta;
                                prev
                            }
                            3 => {
                                *value = prev + delta;
                                *value
                            }
                            _ => {
                                *value = prev + delta;
                                prev
                            }
                        }
                    }
                    _ => 0.0,
                };
                push!(WideValue::Double(out));
            }
            5 => {
                let update = match pop!() {
                    WideValue::Double(d) => d,
                    _ => 0.0,
                };
                let expect = match pop!() {
                    WideValue::Double(d) => d,
                    _ => 0.0,
                };
                let ah = pop_ref_handle!("AtomicDouble.compareAndSet null");
                let ok = match arena.get_mut(ah) {
                    Some(ArenaPayload::AtomicDoubleCell { value })
                        if value.to_bits() == expect.to_bits() =>
                    {
                        *value = update;
                        true
                    }
                    _ => false,
                };
                push!(WideValue::Int(i32::from(ok)));
            }
            6 => {
                let ah = pop_ref_handle!("AtomicDouble.intValue null");
                let v = match arena.get(ah) {
                    Some(ArenaPayload::AtomicDoubleCell { value }) => *value as i32,
                    _ => 0,
                };
                push!(WideValue::Int(v));
            }
            7 => {
                let ah = pop_ref_handle!("AtomicDouble.longValue null");
                let v = match arena.get(ah) {
                    Some(ArenaPayload::AtomicDoubleCell { value }) => *value as i64,
                    _ => 0,
                };
                push!(WideValue::Long(v));
            }
            8 => {
                let ah = pop_ref_handle!("AtomicDouble.floatValue null");
                let v = match arena.get(ah) {
                    Some(ArenaPayload::AtomicDoubleCell { value }) => *value as f32,
                    _ => 0.0,
                };
                push!(WideValue::Float(v));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::UtilIsSymmetrical => {
            let list_val = pop!();
            let height = match pop!() {
                WideValue::Int(i) => i.max(0) as usize,
                _ => 0,
            };
            let width = match pop!() {
                WideValue::Int(i) => i.max(0) as usize,
                _ => 0,
            };
            let items = extract_collection_items(&list_val, arena).unwrap_or_default();
            let mut sym = width.saturating_mul(height) <= items.len();
            if sym {
                'outer: for y in 0..height {
                    for x in 0..(width / 2) {
                        let a = &items[y * width + x];
                        let b = &items[y * width + (width - 1 - x)];
                        if !wide_values_equal(a, b, arena) {
                            sym = false;
                            break 'outer;
                        }
                    }
                }
            }
            push!(WideValue::Int(i32::from(sym)));
        }
        RuntimeStdOp::ConnectionQueryOp(which) => {
            let _conn = pop!();
            match which {
                0 => push!(WideValue::Int(1)), // isConnected -> true on active server session
                1 | 2 | 5 => push!(WideValue::Int(0)), // isMemoryConnection / isEncrypted / isConnecting -> false
                3 => {
                    let h = arena.alloc(ArenaPayload::EnumInstance {
                        class: "net/minecraft/network/protocol/PacketFlow".to_string(),
                        name: "SERVERBOUND".to_string(),
                        ordinal: 0,
                    })?;
                    push!(WideValue::Ref(h));
                }
                4 => {
                    let h = arena.alloc(ArenaPayload::EnumInstance {
                        class: "net/minecraft/network/protocol/PacketFlow".to_string(),
                        name: "CLIENTBOUND".to_string(),
                        ordinal: 1,
                    })?;
                    push!(WideValue::Ref(h));
                }
                _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
            }
        }
        RuntimeStdOp::ThrowableSetStackTrace => {
            let _trace = pop!();
            let _ex = pop!();
        }
        RuntimeStdOp::MapEntryWave5Op(which) => match which {
            0 | 1 => {
                let extractor = arena.alloc_lambda(
                    "java/util/function/Function".to_string(),
                    "apply".to_string(),
                    "$megu/builtin".to_string(),
                    if which == 0 {
                        "entry_key".to_string()
                    } else {
                        "entry_value".to_string()
                    },
                    "(Ljava/lang/Object;)Ljava/lang/Object;".to_string(),
                    true,
                    Vec::new(),
                )?;
                let ch = arena.alloc(ArenaPayload::Comparator {
                    kind: ArenaComparatorKind::KeyExtractor {
                        key_fn: WideValue::Ref(extractor),
                        reversed: false,
                    },
                })?;
                push!(WideValue::Ref(ch));
            }
            2 | 3 => {
                let cmp = pop!();
                let ch = arena.alloc_lambda(
                    "java/util/Comparator".to_string(),
                    "compare".to_string(),
                    "$megu/builtin".to_string(),
                    if which == 2 {
                        "entry_cmp_key".to_string()
                    } else {
                        "entry_cmp_val".to_string()
                    },
                    "(Ljava/lang/Object;Ljava/lang/Object;)I".to_string(),
                    true,
                    vec![cmp],
                )?;
                push!(WideValue::Ref(ch));
            }
            4 => {
                let new_val = pop!();
                let eh = pop_ref_handle!("Map$Entry.setValue null");
                let prev = match arena.get_mut(eh) {
                    Some(ArenaPayload::MapEntry { value, .. }) => {
                        std::mem::replace(value, new_val)
                    }
                    _ => WideValue::Ref(0),
                };
                push!(prev);
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::FuncCombinatorOp(which) => match which {
            0 | 3 | 9 => {
                let pred = pop!();
                let iface = if which == 9 {
                    "java/util/function/BiPredicate"
                } else {
                    "java/util/function/Predicate"
                };
                let lh = arena.alloc_lambda(
                    iface.to_string(),
                    "test".to_string(),
                    "$megu/builtin".to_string(),
                    "pred_negate".to_string(),
                    "(Ljava/lang/Object;)Z".to_string(),
                    true,
                    vec![pred],
                )?;
                push!(WideValue::Ref(lh));
            }
            1 | 2 | 10 | 11 => {
                let p2 = pop!();
                let p1 = pop!();
                let iface = if which >= 10 {
                    "java/util/function/BiPredicate"
                } else {
                    "java/util/function/Predicate"
                };
                let op_name = if which == 1 || which == 10 {
                    "pred_and"
                } else {
                    "pred_or"
                };
                let lh = arena.alloc_lambda(
                    iface.to_string(),
                    "test".to_string(),
                    "$megu/builtin".to_string(),
                    op_name.to_string(),
                    "(Ljava/lang/Object;)Z".to_string(),
                    true,
                    vec![p1, p2],
                )?;
                push!(WideValue::Ref(lh));
            }
            4 => {
                let target = pop!();
                let lh = arena.alloc_lambda(
                    "java/util/function/Predicate".to_string(),
                    "test".to_string(),
                    "$megu/builtin".to_string(),
                    "pred_is_equal".to_string(),
                    "(Ljava/lang/Object;)Z".to_string(),
                    true,
                    vec![target],
                )?;
                push!(WideValue::Ref(lh));
            }
            5 | 6 => {
                let f2 = pop!();
                let f1 = pop!();
                let op_name = if which == 5 { "fn_and_then" } else { "fn_compose" };
                let lh = arena.alloc_lambda(
                    "java/util/function/Function".to_string(),
                    "apply".to_string(),
                    "$megu/builtin".to_string(),
                    op_name.to_string(),
                    "(Ljava/lang/Object;)Ljava/lang/Object;".to_string(),
                    true,
                    vec![f1, f2],
                )?;
                push!(WideValue::Ref(lh));
            }
            7 | 8 => {
                let c2 = pop!();
                let c1 = pop!();
                let iface = if which == 8 {
                    "java/util/function/BiConsumer"
                } else {
                    "java/util/function/Consumer"
                };
                let lh = arena.alloc_lambda(
                    iface.to_string(),
                    "accept".to_string(),
                    "$megu/builtin".to_string(),
                    "consumer_and_then".to_string(),
                    "(Ljava/lang/Object;)V".to_string(),
                    true,
                    vec![c1, c2],
                )?;
                push!(WideValue::Ref(lh));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::StreamWave5Op(which) => match which {
            0 | 1 => {
                let sh = pop_ref_handle!("Stream.iterator/spliterator null");
                let items = match arena.get_mut(sh) {
                    Some(ArenaPayload::Stream { items, consumed }) => {
                        if *consumed {
                            return Err(VmError::TypeMismatch(
                                "Stream has already been operated upon or closed",
                            ));
                        }
                        *consumed = true;
                        items.clone()
                    }
                    _ => Vec::new(),
                };
                let ih = arena.alloc(ArenaPayload::Iterator {
                    items,
                    index: 0,
                    source: None,
                    last_removed: false,
                })?;
                push!(WideValue::Ref(ih));
            }
            2 => {
                let _combiner = pop!();
                let accumulator = pop!();
                let supplier = pop!();
                let sh = pop_ref_handle!("Stream.collect(Supplier,BiConsumer,BiConsumer) null");
                let items = match arena.get_mut(sh) {
                    Some(ArenaPayload::Stream { items, consumed }) => {
                        if *consumed {
                            return Err(VmError::TypeMismatch(
                                "Stream has already been operated upon or closed",
                            ));
                        }
                        *consumed = true;
                        items.clone()
                    }
                    _ => Vec::new(),
                };
                let container = invoke_arena_lambda(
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
                    let _ = invoke_arena_lambda(
                        &accumulator,
                        None,
                        &[container.clone(), item],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth + 1,
                    )?;
                }
                push!(container);
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::CollectionWave5Op(which) => match which {
            0 => {
                let other = pop!();
                let recv = pop!();
                let have = extract_collection_items(&recv, arena).unwrap_or_default();
                let want = extract_collection_items(&other, arena).unwrap_or_default();
                let ok = want
                    .iter()
                    .all(|w| have.iter().any(|h| wide_values_equal(h, w, arena)));
                push!(WideValue::Int(i32::from(ok)));
            }
            1 => {
                let bifn = pop!();
                let mh = pop_ref_handle!("Map.replaceAll null");
                let entries = match arena.get(mh) {
                    Some(ArenaPayload::Map { entries, .. }) => entries.clone(),
                    _ => Vec::new(),
                };
                let mut updated = Vec::with_capacity(entries.len());
                for (k, v) in entries {
                    let nv = invoke_arena_lambda(
                        &bifn,
                        None,
                        &[k.clone(), v.clone()],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth + 1,
                    )?
                    .unwrap_or(WideValue::Ref(0));
                    updated.push((k, nv));
                }
                if let Some(ArenaPayload::Map { entries, .. }) = arena.get_mut(mh) {
                    *entries = updated;
                }
            }
            2 => {
                let obj = pop!();
                let _fh = pop_ref_handle!("Format.format null");
                push!(WideValue::Str(wide_value_to_string(&obj, arena)));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::Slf4jLevelOp(which) => {
            const LEVELS: &[(&str, i32)] = &[
                ("ERROR", 40),
                ("WARN", 30),
                ("INFO", 20),
                ("DEBUG", 10),
                ("TRACE", 0),
            ];
            match which {
                0 => {
                    let mut elems = Vec::with_capacity(LEVELS.len());
                    for &(name, _) in LEVELS {
                        let h = arena.alloc_const_token("org/slf4j/event/Level", name)?;
                        elems.push(WideValue::Ref(h));
                    }
                    let ah = arena.alloc(ArenaPayload::Array {
                        kind: ArrayKind::Ref,
                        element_class: Some("org/slf4j/event/Level".to_string()),
                        elements: elems,
                    })?;
                    push!(WideValue::Ref(ah));
                }
                1 => {
                    let name = wide_value_to_string(&pop!(), arena);
                    let tag = LEVELS
                        .iter()
                        .find(|&&(n, _)| n == name)
                        .map(|&(n, _)| n)
                        .unwrap_or("INFO");
                    let h = arena.alloc_const_token("org/slf4j/event/Level", tag)?;
                    push!(WideValue::Ref(h));
                }
                2 => {
                    let lv = match pop!() {
                        WideValue::Int(i) => i,
                        _ => 20,
                    };
                    let tag = LEVELS
                        .iter()
                        .find(|&&(_, code)| code == lv)
                        .map(|&(n, _)| n)
                        .unwrap_or("INFO");
                    let h = arena.alloc_const_token("org/slf4j/event/Level", tag)?;
                    push!(WideValue::Ref(h));
                }
                3..=6 => {
                    let lh = pop_ref_handle!("org/slf4j/event/Level method on null");
                    let tag = match arena.get(lh) {
                        Some(ArenaPayload::ConstToken { tag, .. }) => *tag,
                        _ => "INFO",
                    };
                    let (ord, code) = LEVELS
                        .iter()
                        .enumerate()
                        .find(|(_, &(n, _))| n == tag)
                        .map(|(i, &(_, c))| (i as i32, c))
                        .unwrap_or((2, 20));
                    match which {
                        3 => push!(WideValue::Int(code)),
                        4 => push!(WideValue::Int(ord)),
                        _ => push!(WideValue::Str(tag.to_string())),
                    }
                }
                _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
            }
        }
        RuntimeStdOp::KotlinThrowUninitProp => {
            let prop = wide_value_to_string(&pop!(), arena);
            return Err(VmError::UncaughtException {
                class: "kotlin/UninitializedPropertyAccessException".to_string(),
                message: Some(format!("lateinit property {prop} has not been initialized")),
            });
        }
        RuntimeStdOp::DistExecutorRunWhenOn => {
            let supplier = pop!();
            let dist = pop!();
            let is_server = match dist {
                WideValue::Ref(h) if is_arena_handle(h) => match arena.get(h) {
                    Some(ArenaPayload::EnumInstance { name, .. }) => name == "DEDICATED_SERVER",
                    Some(ArenaPayload::ConstToken { tag, .. }) => *tag == "DEDICATED_SERVER",
                    _ => false,
                },
                _ => false,
            };
            if is_server {
                let _ = invoke_arena_lambda(
                    &supplier,
                    None,
                    &[],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth + 1,
                )?;
            }
        }
        RuntimeStdOp::GuavaBuilderOp(which) => match which {
            0 | 1 => {
                if which == 1 {
                    let _ = pop!();
                }
                let h = arena.alloc_list(
                    "com/google/common/collect/ImmutableList$Builder",
                    Vec::new(),
                )?;
                push!(WideValue::Ref(h));
            }
            2 | 3 => {
                if which == 3 {
                    let _ = pop!();
                }
                let h = arena.alloc(ArenaPayload::Set {
                    class: "com/google/common/collect/ImmutableSet$Builder",
                    items: Vec::new(),
                })?;
                push!(WideValue::Ref(h));
            }
            4 | 5 => {
                if which == 5 {
                    let _ = pop!();
                }
                let h = arena.alloc_map(
                    "com/google/common/collect/ImmutableMap$Builder",
                    Vec::new(),
                )?;
                push!(WideValue::Ref(h));
            }
            6 => {
                let item = pop!();
                let bh = pop_ref_handle!("Immutable*Builder.add on null");
                match arena.get_mut(bh) {
                    Some(ArenaPayload::List { items, .. }) => {
                        if items.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("Guava builder limit"));
                        }
                        items.push(item);
                    }
                    Some(ArenaPayload::Set { items, .. }) => {
                        let dup = items.iter().any(|x| x == &item);
                        if !dup {
                            if items.len() >= MAX_ARENA_ARRAY_LEN {
                                return Err(VmError::ArenaExhausted("Guava builder limit"));
                            }
                            items.push(item);
                        }
                    }
                    _ => {}
                }
                push!(WideValue::Ref(bh));
            }
            7 => {
                let src = pop!();
                let bh = pop_ref_handle!("Immutable*Builder.addAll on null");
                let extra = match &src {
                    WideValue::Ref(h) if is_arena_handle(*h) => match arena.get_mut(*h) {
                        Some(ArenaPayload::Iterator { items, index, .. }) => {
                            let rest = items[(*index).min(items.len())..].to_vec();
                            *index = items.len();
                            rest
                        }
                        Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                        _ => extract_collection_items(&src, arena).unwrap_or_default(),
                    },
                    _ => extract_collection_items(&src, arena).unwrap_or_default(),
                };
                match arena.get_mut(bh) {
                    Some(ArenaPayload::List { items, .. }) => {
                        if items.len() + extra.len() > MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("Guava builder limit"));
                        }
                        items.extend(extra);
                    }
                    Some(ArenaPayload::Set { items, .. }) => {
                        for it in extra {
                            if !items.iter().any(|x| x == &it) {
                                if items.len() >= MAX_ARENA_ARRAY_LEN {
                                    return Err(VmError::ArenaExhausted("Guava builder limit"));
                                }
                                items.push(it);
                            }
                        }
                    }
                    _ => {}
                }
                push!(WideValue::Ref(bh));
            }
            8 => {
                let val = pop!();
                let key = pop!();
                let bh = pop_ref_handle!("ImmutableMap$Builder.put on null");
                if let Some(ArenaPayload::Map { entries, .. }) = arena.get_mut(bh) {
                    if let Some(existing) = entries.iter_mut().find(|(k, _)| k == &key) {
                        existing.1 = val;
                    } else {
                        if entries.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("Guava map builder limit"));
                        }
                        entries.push((key, val));
                    }
                }
                push!(WideValue::Ref(bh));
            }
            9 => {
                let src = pop!();
                let bh = pop_ref_handle!("ImmutableMap$Builder.putAll on null");
                let pairs: Vec<(WideValue, WideValue)> = match &src {
                    WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
                        Some(ArenaPayload::Map { entries, .. }) => entries.clone(),
                        Some(ArenaPayload::MapEntry { key, value }) => {
                            vec![(key.clone(), value.clone())]
                        }
                        _ => {
                            let items = extract_collection_items(&src, arena).unwrap_or_default();
                            let mut out = Vec::new();
                            for it in items {
                                if let WideValue::Ref(eh) = it {
                                    if let Some(ArenaPayload::MapEntry { key, value }) =
                                        arena.get(eh)
                                    {
                                        out.push((key.clone(), value.clone()));
                                    }
                                }
                            }
                            out
                        }
                    },
                    _ => Vec::new(),
                };
                if let Some(ArenaPayload::Map { entries, .. }) = arena.get_mut(bh) {
                    for (k, v) in pairs {
                        if let Some(existing) = entries.iter_mut().find(|(ek, _)| ek == &k) {
                            existing.1 = v;
                        } else {
                            if entries.len() >= MAX_ARENA_ARRAY_LEN {
                                return Err(VmError::ArenaExhausted("Guava map builder limit"));
                            }
                            entries.push((k, v));
                        }
                    }
                }
                push!(WideValue::Ref(bh));
            }
            10 => {
                let bh = pop_ref_handle!("Immutable*Builder.build on null");
                let built = match arena.get(bh).cloned() {
                    Some(ArenaPayload::List { items, .. }) => {
                        arena.alloc_list("com/google/common/collect/ImmutableList", items)?
                    }
                    Some(ArenaPayload::Set { items, .. }) => arena.alloc(ArenaPayload::Set {
                        class: "com/google/common/collect/ImmutableSet",
                        items,
                    })?,
                    Some(ArenaPayload::Map { entries, .. }) => {
                        arena.alloc_map("com/google/common/collect/ImmutableMap", entries)?
                    }
                    _ => arena.alloc_list("com/google/common/collect/ImmutableList", Vec::new())?,
                };
                push!(WideValue::Ref(built));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::Log4jLevelOp(which) => {
            const LOG4J_LEVELS: &[(&str, i32)] = &[
                ("OFF", 0),
                ("FATAL", 100),
                ("ERROR", 200),
                ("WARN", 300),
                ("INFO", 400),
                ("DEBUG", 500),
                ("TRACE", 600),
                ("ALL", i32::MAX),
            ];
            let lookup_lvl = |arena: &HookArena, v: &WideValue| -> (&'static str, i32) {
                if let WideValue::Ref(h) = *v {
                    if let Some(ArenaPayload::ConstToken { tag, .. }) = arena.get(h) {
                        if let Some(&(n, c)) = LOG4J_LEVELS.iter().find(|&&(n, _)| n == *tag) {
                            return (n, c);
                        }
                    }
                }
                ("INFO", 400)
            };
            match which {
                0 => {
                    let mut elems = Vec::with_capacity(LOG4J_LEVELS.len());
                    for &(name, _) in LOG4J_LEVELS {
                        let h = arena.alloc_const_token("org/apache/logging/log4j/Level", name)?;
                        elems.push(WideValue::Ref(h));
                    }
                    let ah = arena.alloc(ArenaPayload::Array {
                        kind: ArrayKind::Ref,
                        element_class: Some("org/apache/logging/log4j/Level".to_string()),
                        elements: elems,
                    })?;
                    push!(WideValue::Ref(ah));
                }
                1 => {
                    let arg = pop!();
                    let tag = match arg {
                        WideValue::Int(code) => LOG4J_LEVELS
                            .iter()
                            .find(|&&(_, c)| c >= code)
                            .map(|&(n, _)| n)
                            .unwrap_or("ALL"),
                        other => {
                            let s = wide_value_to_string(&other, arena).to_ascii_uppercase();
                            LOG4J_LEVELS
                                .iter()
                                .find(|&&(n, _)| n == s)
                                .map(|&(n, _)| n)
                                .unwrap_or("DEBUG")
                        }
                    };
                    let h = arena.alloc_const_token("org/apache/logging/log4j/Level", tag)?;
                    push!(WideValue::Ref(h));
                }
                2 => {
                    let def = pop!();
                    let name = wide_value_to_string(&pop!(), arena).to_ascii_uppercase();
                    if let Some(&(n, _)) = LOG4J_LEVELS.iter().find(|&&(n, _)| n == name) {
                        let h = arena.alloc_const_token("org/apache/logging/log4j/Level", n)?;
                        push!(WideValue::Ref(h));
                    } else {
                        push!(def);
                    }
                }
                3 => {
                    let recv = pop!();
                    let (_, code) = lookup_lvl(arena, &recv);
                    push!(WideValue::Int(code));
                }
                4 => {
                    let recv = pop!();
                    let (name, _) = lookup_lvl(arena, &recv);
                    push!(WideValue::Str(name.to_string()));
                }
                5 => {
                    let other = pop!();
                    let recv = pop!();
                    let (_, a) = lookup_lvl(arena, &recv);
                    let (_, b) = lookup_lvl(arena, &other);
                    push!(WideValue::Int(i32::from(a <= b)));
                }
                6 => {
                    let other = pop!();
                    let recv = pop!();
                    let (_, a) = lookup_lvl(arena, &recv);
                    let (_, b) = lookup_lvl(arena, &other);
                    push!(WideValue::Int(i32::from(a >= b)));
                }
                7 => {
                    let max_lvl = pop!();
                    let min_lvl = pop!();
                    let recv = pop!();
                    let (_, cur) = lookup_lvl(arena, &recv);
                    let (_, lo) = lookup_lvl(arena, &min_lvl);
                    let (_, hi) = lookup_lvl(arena, &max_lvl);
                    push!(WideValue::Int(i32::from(cur >= lo && cur <= hi)));
                }
                8 => {
                    let recv = pop!();
                    let (name, _) = lookup_lvl(arena, &recv);
                    let h = arena
                        .alloc_const_token("org/apache/logging/log4j/spi/StandardLevel", name)?;
                    push!(WideValue::Ref(h));
                }
                _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
            }
        }
        RuntimeStdOp::MessageFormatOp(which) => {
            let args_val = pop!();
            let pat = if which == 0 {
                wide_value_to_string(&pop!(), arena)
            } else {
                let fh = pop_ref_handle!("MessageFormat.format null");
                match arena.get(fh) {
                    Some(ArenaPayload::DecimalFormat { pattern, .. }) => pattern.clone(),
                    _ => String::new(),
                }
            };
            let elems: Vec<String> = match &args_val {
                WideValue::Ref(h) if is_arena_handle(*h) => match arena.get(*h) {
                    Some(ArenaPayload::Array { elements, .. }) => elements
                        .iter()
                        .map(|e| wide_value_to_string(e, arena))
                        .collect(),
                    _ => vec![wide_value_to_string(&args_val, arena)],
                },
                _ => vec![wide_value_to_string(&args_val, arena)],
            };
            let mut out = pat;
            for (i, rep) in elems.iter().enumerate() {
                let placeholder = format!("{{{i}}}");
                if out.contains(&placeholder) {
                    out = out.replace(&placeholder, rep);
                }
            }
            push!(WideValue::Str(out));
        }
        RuntimeStdOp::JavaTimeOp(which) => match which {
            0 => {
                let h = arena.alloc(ArenaPayload::DateVal { millis: 0 })?;
                push!(WideValue::Ref(h));
            }
            1 => {
                let arg = pop!();
                let h = match arg {
                    WideValue::Int(secs) => arena.alloc(ArenaPayload::DateVal {
                        millis: i64::from(secs) * 1000,
                    })?,
                    other => {
                        let s = wide_value_to_string(&other, arena);
                        arena.alloc(ArenaPayload::DateTimeFormatter { pattern: s })?
                    }
                };
                push!(WideValue::Ref(h));
            }
            2 => {
                let val = match pop!() {
                    WideValue::Long(l) => l,
                    WideValue::Int(i) => i64::from(i),
                    _ => 0,
                };
                let h = arena.alloc(ArenaPayload::DateVal { millis: val })?;
                push!(WideValue::Ref(h));
            }
            3 => {
                let recv = pop!();
                match recv {
                    WideValue::Ref(h) if is_arena_handle(h) => match arena.get(h) {
                        Some(ArenaPayload::DateTimeFormatter { pattern }) => {
                            push!(WideValue::Str(pattern.clone()));
                        }
                        Some(ArenaPayload::ConstToken { tag, .. }) => {
                            push!(WideValue::Str((*tag).to_string()));
                        }
                        Some(ArenaPayload::DateVal { millis }) => {
                            let ms = *millis;
                            let nh = arena.alloc(ArenaPayload::DateVal { millis: ms })?;
                            push!(WideValue::Ref(nh));
                        }
                        _ => {
                            let nh = arena.alloc(ArenaPayload::DateVal { millis: 0 })?;
                            push!(WideValue::Ref(nh));
                        }
                    },
                    _ => {
                        let nh = arena.alloc(ArenaPayload::DateVal { millis: 0 })?;
                        push!(WideValue::Ref(nh));
                    }
                }
            }
            4 => {
                let arg = pop!();
                let recv = pop!();
                let is_fmt = matches!(
                    arg,
                    WideValue::Ref(h) if matches!(arena.get(h), Some(ArenaPayload::DateTimeFormatter { .. }))
                );
                if is_fmt {
                    push!(WideValue::Str(wide_value_to_string(&recv, arena)));
                } else {
                    let ms = match recv {
                        WideValue::Ref(h) => match arena.get(h) {
                            Some(ArenaPayload::DateVal { millis }) => *millis,
                            _ => 0,
                        },
                        _ => 0,
                    };
                    let nh = arena.alloc(ArenaPayload::DateVal { millis: ms })?;
                    push!(WideValue::Ref(nh));
                }
            }
            5 => {
                let recv = pop!();
                let ms = match recv {
                    WideValue::Ref(h) => match arena.get(h) {
                        Some(ArenaPayload::DateVal { millis }) => *millis,
                        _ => 0,
                    },
                    _ => 0,
                };
                push!(WideValue::Long(ms));
            }
            6 => {
                let recv = pop!();
                let ms = match recv {
                    WideValue::Ref(h) => match arena.get(h) {
                        Some(ArenaPayload::DateVal { millis }) => *millis,
                        _ => 0,
                    },
                    _ => 0,
                };
                push!(WideValue::Int((ms % 1000) as i32));
            }
            7 => {
                let _arg2 = pop!();
                let arg1 = pop!();
                let ms = match arg1 {
                    WideValue::Ref(h) => match arena.get(h) {
                        Some(ArenaPayload::DateVal { millis }) => *millis,
                        _ => 0,
                    },
                    _ => 0,
                };
                let nh = arena.alloc(ArenaPayload::DateVal { millis: ms })?;
                push!(WideValue::Ref(nh));
            }
            8 => {
                let c = pop_int!();
                let b = pop_int!();
                let a = pop_int!();
                let ms = (i64::from(a) * 365 + i64::from(b) * 30 + i64::from(c)) * 86_400_000;
                let nh = arena.alloc(ArenaPayload::DateVal { millis: ms })?;
                push!(WideValue::Ref(nh));
            }
            _ => return Err(VmError::Malformed("unknown runtime op discriminant")),
        },
        RuntimeStdOp::CollectorsCollectingAndThen => {
            let finisher = pop!();
            let ch = pop_ref_handle!("Collectors.collectingAndThen downstream null");
            let downstream = match arena.get(ch) {
                Some(ArenaPayload::Collector { kind }) => kind.clone(),
                _ => {
                    return Err(VmError::TypeMismatch(
                        "Collectors.collectingAndThen expected Collector",
                    ))
                }
            };
            let h = arena.alloc_collector(StreamCollectorKind::CollectingAndThen {
                downstream: Box::new(downstream),
                finisher,
            })?;
            push!(WideValue::Ref(h));
        }
        _ => {
            return super::execute_runtime_std_op_wave6::execute_runtime_std_op_wave6(
                op, stack, slots, max_stack, caller, host, fuel, executed, arena, depth,
            );
        }
    }
    Ok(())
}
