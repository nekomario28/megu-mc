// SPDX-License-Identifier: LGPL-3.0-or-later
#![allow(unused_macros)]
//! Pure-JDK opcode execution, part 3: the declarative DFU `DataResult`/`Codec`/`MapCodec`/
//! `RecordCodecBuilder` family and the runtime-standard/extension hand-off.

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_pure_jdk_op_datafixer(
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
        // --- Pure declarative DFU DataResult / Codec / MapCodec / RecordCodecBuilder ---
        PureJdkOp::DataResultSuccess => {
            let v = pop!();
            let h = arena.alloc_data_result(Some(v), None)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::DataResultError => {
            let supplier = pop!();
            let msg_val =
                invoke_arena_lambda(&supplier, None, &[], caller, host, fuel, executed, arena, depth)?
                    .ok_or(VmError::TypeMismatch("DataResult.error supplier returned void"))?;
            let msg = wide_value_to_display(&msg_val, arena);
            let h = arena.alloc_data_result(None, Some(msg))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::DataResultIsSuccess => {
            let dh = pop_ref_handle!("DataResult.isSuccess on null");
            let ok = match arena.get(dh) {
                Some(ArenaPayload::DataResult { ok, .. }) => ok.is_some(),
                _ => return Err(VmError::TypeMismatch("DataResult.isSuccess requires DataResult")),
            };
            push!(WideValue::Int(i32::from(ok)));
        }
        PureJdkOp::DataResultIsError => {
            let dh = pop_ref_handle!("DataResult.isError on null");
            let err = match arena.get(dh) {
                Some(ArenaPayload::DataResult { err, .. }) => err.is_some(),
                _ => return Err(VmError::TypeMismatch("DataResult.isError requires DataResult")),
            };
            push!(WideValue::Int(i32::from(err)));
        }
        PureJdkOp::DataResultResult => {
            let dh = pop_ref_handle!("DataResult.result on null");
            let ok = match arena.get(dh) {
                Some(ArenaPayload::DataResult { ok, .. }) => ok.clone(),
                _ => return Err(VmError::TypeMismatch("DataResult.result requires DataResult")),
            };
            let h = arena.alloc_optional(ok)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::DataResultErrorOpt => {
            let dh = pop_ref_handle!("DataResult.error on null");
            let err = match arena.get(dh) {
                Some(ArenaPayload::DataResult { err, .. }) => err.clone().map(WideValue::Str),
                _ => return Err(VmError::TypeMismatch("DataResult.error requires DataResult")),
            };
            let h = arena.alloc_optional(err)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::DataResultGetOrThrow0 => {
            let dh = pop_ref_handle!("DataResult.getOrThrow on null");
            match arena.get(dh).cloned() {
                Some(ArenaPayload::DataResult { ok: Some(v), .. }) => push!(v),
                Some(ArenaPayload::DataResult { err, .. }) => {
                    return Err(VmError::UncaughtException {
                        class: "java/lang/IllegalStateException".to_string(),
                        message: err,
                    })
                }
                _ => return Err(VmError::TypeMismatch("DataResult.getOrThrow requires DataResult")),
            }
        }
        PureJdkOp::DataResultGetOrThrow1 => {
            let ex_fn = pop!();
            let dh = pop_ref_handle!("DataResult.getOrThrow(Function) on null");
            match arena.get(dh).cloned() {
                Some(ArenaPayload::DataResult { ok: Some(v), .. }) => push!(v),
                Some(ArenaPayload::DataResult { err, .. }) => {
                    let msg = err.unwrap_or_default();
                    let ex = invoke_arena_lambda(
                        &ex_fn,
                        None,
                        &[WideValue::Str(msg.clone())],
                        caller,
                        host,
                        fuel,
                        executed,
                        arena,
                        depth,
                    )?;
                    let cls = ex
                        .as_ref()
                        .and_then(|v| resolve_runtime_class(v, arena, host).map(Cow::into_owned))
                        .unwrap_or_else(|| "java/lang/IllegalStateException".to_string());
                    return Err(VmError::UncaughtException {
                        class: cls,
                        message: Some(msg),
                    });
                }
                _ => return Err(VmError::TypeMismatch("DataResult.getOrThrow requires DataResult")),
            }
        }
        PureJdkOp::DataResultMap => {
            let func = pop!();
            let dh = pop_ref_handle!("DataResult.map on null");
            match arena.get(dh).cloned() {
                Some(ArenaPayload::DataResult { ok: Some(v), err }) => {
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
                    .ok_or(VmError::TypeMismatch("DataResult.map returned void"))?;
                    let h = arena.alloc_data_result(Some(mapped), err)?;
                    push!(WideValue::Ref(h));
                }
                Some(ArenaPayload::DataResult { ok: None, .. }) => push!(WideValue::Ref(dh)),
                _ => return Err(VmError::TypeMismatch("DataResult.map requires DataResult")),
            }
        }
        PureJdkOp::DataResultFlatMap => {
            let func = pop!();
            let dh = pop_ref_handle!("DataResult.flatMap on null");
            match arena.get(dh).cloned() {
                Some(ArenaPayload::DataResult { ok: Some(v), .. }) => {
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
                    .ok_or(VmError::TypeMismatch("DataResult.flatMap returned void"))?;
                    push!(res);
                }
                Some(ArenaPayload::DataResult { ok: None, .. }) => push!(WideValue::Ref(dh)),
                _ => return Err(VmError::TypeMismatch("DataResult.flatMap requires DataResult")),
            }
        }
        PureJdkOp::DataResultPromotePartial => {
            let consumer = pop!();
            let dh = pop_ref_handle!("DataResult.promotePartial on null");
            if let Some(ArenaPayload::DataResult {
                err: Some(msg), ..
            }) = arena.get(dh).cloned()
            {
                invoke_arena_lambda(
                    &consumer,
                    None,
                    &[WideValue::Str(msg)],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?;
            }
            push!(WideValue::Ref(dh));
        }
        PureJdkOp::CodecFieldOf => {
            let WideValue::Str(name) = pop!() else {
                return Err(VmError::TypeMismatch("Codec.fieldOf expects String field name"));
            };
            let inner = extract_codec_desc(&pop!(), arena)?;
            let h = arena.alloc_codec(
                "com/mojang/serialization/MapCodec",
                CodecDescriptor::Field {
                    name,
                    inner: Box::new(inner),
                    optional: false,
                    default_val: None,
                },
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CodecOptionalFieldOf1 => {
            let WideValue::Str(name) = pop!() else {
                return Err(VmError::TypeMismatch("Codec.optionalFieldOf expects String name"));
            };
            let inner = extract_codec_desc(&pop!(), arena)?;
            let h = arena.alloc_codec(
                "com/mojang/serialization/MapCodec",
                CodecDescriptor::Field {
                    name,
                    inner: Box::new(inner),
                    optional: true,
                    default_val: None,
                },
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CodecOptionalFieldOf2 => {
            let default_val = pop!();
            let WideValue::Str(name) = pop!() else {
                return Err(VmError::TypeMismatch("Codec.optionalFieldOf expects String name"));
            };
            let inner = extract_codec_desc(&pop!(), arena)?;
            let h = arena.alloc_codec(
                "com/mojang/serialization/MapCodec",
                CodecDescriptor::Field {
                    name,
                    inner: Box::new(inner),
                    optional: true,
                    default_val: Some(default_val),
                },
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CodecForGetter => {
            let getter = pop!();
            let codec = extract_codec_desc(&pop!(), arena)?;
            let h = arena.alloc_codec(
                "com/mojang/serialization/codecs/RecordCodecBuilder",
                CodecDescriptor::ForGetter {
                    codec: Box::new(codec),
                    getter,
                },
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CodecListOf => {
            let inner = extract_codec_desc(&pop!(), arena)?;
            let h = arena.alloc_codec(
                "com/mojang/serialization/Codec",
                CodecDescriptor::ListOf(Box::new(inner)),
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CodecXmap => {
            let from_fn = pop!();
            let to_fn = pop!();
            let recv = pop!();
            let cls = match recv {
                WideValue::Ref(h) => match arena.get(h) {
                    Some(ArenaPayload::Codec { class, .. }) => *class,
                    _ => "com/mojang/serialization/Codec",
                },
                _ => "com/mojang/serialization/Codec",
            };
            let inner = extract_codec_desc(&recv, arena)?;
            let h = arena.alloc_codec(
                cls,
                CodecDescriptor::Xmap {
                    inner: Box::new(inner),
                    to_fn,
                    from_fn,
                },
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CodecUnit => {
            let val = pop!();
            let h = arena.alloc_codec("com/mojang/serialization/Codec", CodecDescriptor::Unit(val))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CodecCodec => {
            let inner = extract_codec_desc(&pop!(), arena)?;
            let h = arena.alloc_codec(
                "com/mojang/serialization/Codec",
                CodecDescriptor::CodecView(Box::new(inner)),
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::RecordCodecBuilderCreate | PureJdkOp::RecordCodecBuilderMapCodec => {
            let builder_fn = pop!();
            let inst_h = arena.alloc_codec(
                "com/mojang/serialization/codecs/RecordCodecBuilder$Instance",
                CodecDescriptor::RecordBuilderInstance,
            )?;
            let app = invoke_arena_lambda(
                &builder_fn,
                None,
                &[WideValue::Ref(inst_h)],
                caller,
                host,
                fuel,
                executed,
                arena,
                depth,
            )?
            .ok_or(VmError::TypeMismatch("RecordCodecBuilder lambda returned void"))?;
            let desc = extract_codec_desc(&app, arena)?;
            let cls = if matches!(op, PureJdkOp::RecordCodecBuilderMapCodec) {
                "com/mojang/serialization/MapCodec"
            } else {
                "com/mojang/serialization/Codec"
            };
            let h = arena.alloc_codec(cls, desc)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CodecInstanceGroup(n) => {
            let mut fields = Vec::with_capacity(usize::from(n));
            for _ in 0..n {
                fields.push(extract_codec_desc(&pop!(), arena)?);
            }
            fields.reverse();
            let _instance = pop!();
            let cls = match n {
                1 => "com/mojang/datafixers/Products$P1",
                2 => "com/mojang/datafixers/Products$P2",
                3 => "com/mojang/datafixers/Products$P3",
                4 => "com/mojang/datafixers/Products$P4",
                5 => "com/mojang/datafixers/Products$P5",
                6 => "com/mojang/datafixers/Products$P6",
                7 => "com/mojang/datafixers/Products$P7",
                8 => "com/mojang/datafixers/Products$P8",
                9 => "com/mojang/datafixers/Products$P9",
                10 => "com/mojang/datafixers/Products$P10",
                11 => "com/mojang/datafixers/Products$P11",
                12 => "com/mojang/datafixers/Products$P12",
                13 => "com/mojang/datafixers/Products$P13",
                14 => "com/mojang/datafixers/Products$P14",
                15 => "com/mojang/datafixers/Products$P15",
                _ => "com/mojang/datafixers/Products$P16",
            };
            let h = arena.alloc_codec(cls, CodecDescriptor::RecordGroup(fields))?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CodecProductsApply => {
            let ctor = pop!();
            let _applicative = pop!();
            let prod = extract_codec_desc(&pop!(), arena)?;
            let fields = match prod {
                CodecDescriptor::RecordGroup(fs) => fs,
                other => vec![other],
            };
            let h = arena.alloc_codec(
                "com/mojang/datafixers/kinds/App",
                CodecDescriptor::RecordApplied { fields, ctor },
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::GuavaNewList0(cls) => {
            let h = arena.alloc_list(cls, Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::GuavaNewListCapacity => {
            let cap = pop_int!();
            if cap < 0 {
                return Err(VmError::TypeMismatch("negative initial capacity"));
            }
            let h = arena.alloc_list("java/util/ArrayList", Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::GuavaNewListArray => {
            let arr_h = pop_ref_handle!("Lists.newArrayList on null array");
            let items = match arena.get(arr_h) {
                Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                _ => return Err(VmError::TypeMismatch("Lists.newArrayList requires Object[]")),
            };
            let h = arena.alloc_list("java/util/ArrayList", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::GuavaNewListIterable => {
            let src = pop!();
            let items = extract_collection_items(&src, arena)?;
            let h = arena.alloc_list("java/util/ArrayList", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::GuavaNewSet0(cls) => {
            let h = arena.alloc_set(cls, Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::GuavaNewSetArray => {
            let arr_h = pop_ref_handle!("Sets.newHashSet on null array");
            let raw = match arena.get(arr_h) {
                Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                _ => return Err(VmError::TypeMismatch("Sets.newHashSet requires Object[]")),
            };
            let mut items = Vec::new();
            for item in raw {
                if !items.iter().any(|x| wide_values_equal(x, &item, arena)) {
                    items.push(item);
                }
            }
            let h = arena.alloc_set("java/util/HashSet", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::GuavaNewSetIterable => {
            let src = pop!();
            let raw = extract_collection_items(&src, arena)?;
            let mut items = Vec::new();
            for item in raw {
                if !items.iter().any(|x| wide_values_equal(x, &item, arena)) {
                    items.push(item);
                }
            }
            let h = arena.alloc_set("java/util/HashSet", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::GuavaNewMap0(cls) => {
            let h = arena.alloc_map(cls, Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::GuavaNewMapCapacity => {
            let cap = pop_int!();
            if cap < 0 {
                return Err(VmError::TypeMismatch("negative initial capacity"));
            }
            let h = arena.alloc_map("java/util/HashMap", Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::KotlinLambdaSuperInit => {
            let _arity = pop_int!();
            let recv = pop!();
            if matches!(recv, WideValue::Ref(0)) || !recv.is_ref_kind() {
                return Err(VmError::TypeMismatch("kotlin.jvm.internal.Lambda.<init> on null"));
            }
        }
        PureJdkOp::JulGetLogger => {
            let name = wide_value_to_display(&pop!(), arena);
            let h = arena.alloc_logger("java/util/logging/Logger", name)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::JulIsLoggable => {
            let _level = pop!();
            let _logger = pop!();
            push!(WideValue::Int(1));
        }
        PureJdkOp::LoggerGetName => {
            let lh = pop_ref_handle!("Logger.getName on null");
            let name = match arena.get(lh) {
                Some(ArenaPayload::Logger { name, .. }) => name.clone(),
                _ => caller.class_name.clone(),
            };
            push!(WideValue::Str(name));
        }
        PureJdkOp::UtilMakeConsumer => {
            let consumer = pop!();
            let obj = pop!();
            let _ = invoke_arena_lambda(
                &consumer,
                None,
                std::slice::from_ref(&obj),
                caller,
                host,
                fuel,
                executed,
                arena,
                depth,
            )?;
            push!(obj);
        }
        PureJdkOp::UtilMakeSupplier => {
            let supplier = pop!();
            let val =
                invoke_arena_lambda(&supplier, None, &[], caller, host, fuel, executed, arena, depth)?
                    .unwrap_or(WideValue::Ref(0));
            push!(val);
        }
        PureJdkOp::UtilMakeDescriptionId => {
            let rl = pop!();
            let kind = wide_value_to_display(&pop!(), arena);
            let suffix = if matches!(rl, WideValue::Ref(0)) {
                "unregistered_sadface".to_string()
            } else {
                wide_value_to_display(&rl, arena).replace(':', ".")
            };
            let out = format!("{kind}.{suffix}");
            if out.len() > MAX_STRING_LEN {
                return Err(VmError::StringTooLong {
                    len: out.len(),
                    max: MAX_STRING_LEN,
                });
            }
            push!(WideValue::Str(out));
        }
        PureJdkOp::UtilCopyAndAdd => {
            let elem = pop!();
            let list_val = pop!();
            let mut items = extract_collection_items(&list_val, arena)?;
            if items.len() >= MAX_ARENA_ARRAY_LEN {
                return Err(VmError::ArenaExhausted("Util.copyAndAdd list cap"));
            }
            items.push(elem);
            let h = arena.alloc_list("java/util/ArrayList", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UtilGetMillis => {
            push!(WideValue::Long(0));
        }
        PureJdkOp::ThreadLocalWithInitial => {
            let supplier = pop!();
            if matches!(supplier, WideValue::Ref(0)) {
                return Err(VmError::TypeMismatch("ThreadLocal.withInitial null supplier"));
            }
            let h = arena.alloc(ArenaPayload::ThreadLocal {
                value: None,
                supplier: Some(supplier),
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::ThreadLocalGet => {
            let th = pop_ref_handle!("ThreadLocal.get on null");
            let (existing, supplier) = match arena.get(th) {
                Some(ArenaPayload::ThreadLocal { value, supplier }) => {
                    (value.clone(), supplier.clone())
                }
                _ => return Err(VmError::TypeMismatch("ThreadLocal.get requires ThreadLocal")),
            };
            let out = if let Some(v) = existing {
                v
            } else if let Some(sup) = supplier {
                let init = invoke_arena_lambda(
                    &sup, None, &[], caller, host, fuel, executed, arena, depth,
                )?
                .unwrap_or(WideValue::Ref(0));
                if let Some(ArenaPayload::ThreadLocal { value, .. }) = arena.get_mut(th) {
                    *value = Some(init.clone());
                }
                init
            } else {
                WideValue::Ref(0)
            };
            push!(out);
        }
        PureJdkOp::ThreadLocalSet => {
            let nv = pop!();
            let th = pop_ref_handle!("ThreadLocal.set on null");
            match arena.get_mut(th) {
                Some(ArenaPayload::ThreadLocal { value, .. }) => *value = Some(nv),
                _ => return Err(VmError::TypeMismatch("ThreadLocal.set requires ThreadLocal")),
            }
        }
        PureJdkOp::ThreadLocalRemove => {
            let th = pop_ref_handle!("ThreadLocal.remove on null");
            match arena.get_mut(th) {
                Some(ArenaPayload::ThreadLocal { value, .. }) => *value = None,
                _ => return Err(VmError::TypeMismatch("ThreadLocal.remove requires ThreadLocal")),
            }
        }
        PureJdkOp::RefGet => {
            let rh = pop_ref_handle!("Reference.get on null");
            let v = match arena.get(rh) {
                Some(ArenaPayload::Atomic { value, .. }) => value.clone(),
                _ => return Err(VmError::TypeMismatch("Reference.get requires Reference")),
            };
            push!(v);
        }
        PureJdkOp::RefClear => {
            let rh = pop_ref_handle!("Reference.clear on null");
            match arena.get_mut(rh) {
                Some(ArenaPayload::Atomic { value, .. }) => *value = WideValue::Ref(0),
                _ => return Err(VmError::TypeMismatch("Reference.clear requires Reference")),
            }
        }
        PureJdkOp::ConcurrentHashMapNewKeySet0 => {
            let h = arena.alloc_set("java/util/concurrent/ConcurrentHashMap$KeySetView", Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::ConcurrentHashMapNewKeySet1 => {
            let cap = pop_int!();
            if cap < 0 {
                return Err(VmError::TypeMismatch("negative initial capacity"));
            }
            let h = arena.alloc_set("java/util/concurrent/ConcurrentHashMap$KeySetView", Vec::new())?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::FunctionIdentity(iface) => {
            let h = arena.alloc_lambda(
                iface.to_string(),
                "apply".to_string(),
                "$megu/builtin".to_string(),
                "identity".to_string(),
                "(Ljava/lang/Object;)Ljava/lang/Object;".to_string(),
                true,
                Vec::new(),
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::PredicateNegate | PureJdkOp::PredicateNot => {
            let pred = pop!();
            if matches!(pred, WideValue::Ref(0)) {
                return Err(VmError::TypeMismatch("Predicate.negate/not on null"));
            }
            let h = arena.alloc_lambda(
                "java/util/function/Predicate".to_string(),
                "test".to_string(),
                "$megu/builtin".to_string(),
                "pred_negate".to_string(),
                "(Ljava/lang/Object;)Z".to_string(),
                true,
                vec![pred],
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::PredicateAnd => {
            let other = pop!();
            let recv = pop!();
            if matches!(recv, WideValue::Ref(0)) || matches!(other, WideValue::Ref(0)) {
                return Err(VmError::TypeMismatch("Predicate.and on null"));
            }
            let h = arena.alloc_lambda(
                "java/util/function/Predicate".to_string(),
                "test".to_string(),
                "$megu/builtin".to_string(),
                "pred_and".to_string(),
                "(Ljava/lang/Object;)Z".to_string(),
                true,
                vec![recv, other],
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::PredicateOr => {
            let other = pop!();
            let recv = pop!();
            if matches!(recv, WideValue::Ref(0)) || matches!(other, WideValue::Ref(0)) {
                return Err(VmError::TypeMismatch("Predicate.or on null"));
            }
            let h = arena.alloc_lambda(
                "java/util/function/Predicate".to_string(),
                "test".to_string(),
                "$megu/builtin".to_string(),
                "pred_or".to_string(),
                "(Ljava/lang/Object;)Z".to_string(),
                true,
                vec![recv, other],
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::FunctionAndThen => {
            let after = pop!();
            let recv = pop!();
            if matches!(recv, WideValue::Ref(0)) || matches!(after, WideValue::Ref(0)) {
                return Err(VmError::TypeMismatch("Function.andThen on null"));
            }
            let h = arena.alloc_lambda(
                "java/util/function/Function".to_string(),
                "apply".to_string(),
                "$megu/builtin".to_string(),
                "fn_and_then".to_string(),
                "(Ljava/lang/Object;)Ljava/lang/Object;".to_string(),
                true,
                vec![recv, after],
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::FunctionCompose => {
            let before = pop!();
            let recv = pop!();
            if matches!(recv, WideValue::Ref(0)) || matches!(before, WideValue::Ref(0)) {
                return Err(VmError::TypeMismatch("Function.compose on null"));
            }
            let h = arena.alloc_lambda(
                "java/util/function/Function".to_string(),
                "apply".to_string(),
                "$megu/builtin".to_string(),
                "fn_compose".to_string(),
                "(Ljava/lang/Object;)Ljava/lang/Object;".to_string(),
                true,
                vec![recv, before],
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::ConsumerAndThen => {
            let after = pop!();
            let recv = pop!();
            if matches!(recv, WideValue::Ref(0)) || matches!(after, WideValue::Ref(0)) {
                return Err(VmError::TypeMismatch("Consumer.andThen on null"));
            }
            let h = arena.alloc_lambda(
                "java/util/function/Consumer".to_string(),
                "accept".to_string(),
                "$megu/builtin".to_string(),
                "consumer_and_then".to_string(),
                "(Ljava/lang/Object;)V".to_string(),
                true,
                vec![recv, after],
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::ListGetFirst => {
            let lh = pop_ref_handle!("List/Queue.getFirst/peek on null");
            let val = match arena.get(lh) {
                Some(ArenaPayload::List { items, .. }) => {
                    items.first().cloned().unwrap_or(WideValue::Ref(0))
                }
                _ => return Err(VmError::TypeMismatch("expected arena List/Deque")),
            };
            push!(val);
        }
        PureJdkOp::ListGetLast => {
            let lh = pop_ref_handle!("List/Deque.getLast/peekLast on null");
            let val = match arena.get(lh) {
                Some(ArenaPayload::List { items, .. }) => {
                    items.last().cloned().unwrap_or(WideValue::Ref(0))
                }
                _ => return Err(VmError::TypeMismatch("expected arena List/Deque")),
            };
            push!(val);
        }
        PureJdkOp::ListRemoveFirst => {
            let lh = pop_ref_handle!("List/Queue.removeFirst/poll on null");
            let val = match arena.get_mut(lh) {
                Some(ArenaPayload::List { items, .. }) => {
                    if items.is_empty() {
                        WideValue::Ref(0)
                    } else {
                        items.remove(0)
                    }
                }
                _ => return Err(VmError::TypeMismatch("expected arena List/Deque")),
            };
            push!(val);
        }
        PureJdkOp::ListRemoveLast => {
            let lh = pop_ref_handle!("List/Deque.removeLast/pollLast on null");
            let val = match arena.get_mut(lh) {
                Some(ArenaPayload::List { items, .. }) => items.pop().unwrap_or(WideValue::Ref(0)),
                _ => return Err(VmError::TypeMismatch("expected arena List/Deque")),
            };
            push!(val);
        }
        PureJdkOp::ListAddFirst => {
            let elem = pop!();
            let lh = pop_ref_handle!("List/Deque.addFirst/push on null");
            match arena.get_mut(lh) {
                Some(ArenaPayload::List { items, .. }) => {
                    if items.len() >= MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::ArenaExhausted("arena list element cap"));
                    }
                    items.insert(0, elem);
                }
                _ => return Err(VmError::TypeMismatch("expected arena List/Deque")),
            }
        }
        PureJdkOp::ListAddLast => {
            let elem = pop!();
            let lh = pop_ref_handle!("List/Deque.addLast on null");
            match arena.get_mut(lh) {
                Some(ArenaPayload::List { items, .. }) => {
                    if items.len() >= MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::ArenaExhausted("arena list element cap"));
                    }
                    items.push(elem);
                }
                _ => return Err(VmError::TypeMismatch("expected arena List/Deque")),
            }
        }
        PureJdkOp::ListOfferFirst => {
            let elem = pop!();
            let lh = pop_ref_handle!("Deque.offerFirst on null");
            match arena.get_mut(lh) {
                Some(ArenaPayload::List { items, .. }) => {
                    if items.len() >= MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::ArenaExhausted("arena list element cap"));
                    }
                    items.insert(0, elem);
                }
                _ => return Err(VmError::TypeMismatch("expected arena List/Deque")),
            }
            push!(WideValue::Int(1));
        }
        PureJdkOp::ListOfferLast => {
            let elem = pop!();
            let lh = pop_ref_handle!("Queue/Deque.offer on null");
            match arena.get_mut(lh) {
                Some(ArenaPayload::List { items, .. }) => {
                    if items.len() >= MAX_ARENA_ARRAY_LEN {
                        return Err(VmError::ArenaExhausted("arena list element cap"));
                    }
                    items.push(elem);
                }
                _ => return Err(VmError::TypeMismatch("expected arena List/Deque")),
            }
            push!(WideValue::Int(1));
        }
        PureJdkOp::ListReversed => {
            let lh = pop_ref_handle!("List.reversed on null");
            let mut items = match arena.get(lh) {
                Some(ArenaPayload::List { items, .. }) => items.clone(),
                _ => return Err(VmError::TypeMismatch("expected arena List/Deque")),
            };
            items.reverse();
            let h = arena.alloc_list("java/util/ArrayList", items)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UtilFixedSizeList => {
            let expected = pop_int!();
            let list_val = pop!();
            let items = extract_collection_items(&list_val, arena)?;
            let h = if expected >= 0 && items.len() == expected as usize {
                arena.alloc_data_result(Some(list_val), None)?
            } else {
                arena.alloc_data_result(
                    None,
                    Some(format!("Input is not a list of {expected} elements")),
                )?
            };
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UtilFixedSizeIntStream => {
            let expected = pop_int!();
            let sh = pop_ref_handle!("Util.fixedSize(IntStream) on null");
            let elems = match arena.get_mut(sh) {
                Some(ArenaPayload::IntStream { items, consumed }) => {
                    if *consumed {
                        return Err(VmError::TypeMismatch("IntStream already consumed"));
                    }
                    *consumed = true;
                    items.clone()
                }
                _ => return Err(VmError::TypeMismatch("expected IntStream")),
            };
            let h = if expected >= 0 && elems.len() == expected as usize {
                let arr_h = arena.alloc(ArenaPayload::Array {
                    kind: ArrayKind::Int,
                    element_class: None,
                    elements: elems.into_iter().map(WideValue::Int).collect(),
                })?;
                arena.alloc_data_result(Some(WideValue::Ref(arr_h)), None)?
            } else {
                arena.alloc_data_result(
                    None,
                    Some(format!("Input is not a list of {expected} ints")),
                )?
            };
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UtilCreateIndexLookup => {
            let list_val = pop!();
            let items = extract_collection_items(&list_val, arena)?;
            let h = arena.alloc_lambda(
                "java/util/function/ToIntFunction".to_string(),
                "applyAsInt".to_string(),
                "$megu/builtin".to_string(),
                "index_lookup".to_string(),
                "(Ljava/lang/Object;)I".to_string(),
                true,
                items,
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::DatagenIsRunning => {
            push!(WideValue::Int(0));
        }
        PureJdkOp::DurationOfUnit(scale) => {
            let amount = match pop!() {
                WideValue::Long(v) => v,
                _ => return Err(VmError::TypeMismatch("Duration.of* requires long")),
            };
            let nanos = i128::from(amount).saturating_mul(scale);
            let h = arena.alloc(ArenaPayload::Duration { nanos })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::DurationOfSeconds2 => {
            let nano_adj = match pop!() {
                WideValue::Long(v) => v,
                _ => return Err(VmError::TypeMismatch("Duration.ofSeconds requires long")),
            };
            let secs = match pop!() {
                WideValue::Long(v) => v,
                _ => return Err(VmError::TypeMismatch("Duration.ofSeconds requires long")),
            };
            let nanos = i128::from(secs)
                .saturating_mul(1_000_000_000)
                .saturating_add(i128::from(nano_adj));
            let h = arena.alloc(ArenaPayload::Duration { nanos })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::DurationToUnit(scale) => {
            let dh = pop_ref_handle!("Duration.to* on null");
            let nanos = match arena.get(dh) {
                Some(ArenaPayload::Duration { nanos }) => *nanos,
                _ => return Err(VmError::TypeMismatch("expected Duration")),
            };
            let val = (nanos / scale).clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
            push!(WideValue::Long(val));
        }
        PureJdkOp::DurationGetNano => {
            let dh = pop_ref_handle!("Duration.getNano on null");
            let nanos = match arena.get(dh) {
                Some(ArenaPayload::Duration { nanos }) => *nanos,
                _ => return Err(VmError::TypeMismatch("expected Duration")),
            };
            let rem = nanos.rem_euclid(1_000_000_000) as i32;
            push!(WideValue::Int(rem));
        }
        PureJdkOp::DurationIsZero => {
            let dh = pop_ref_handle!("Duration.isZero on null");
            let z = match arena.get(dh) {
                Some(ArenaPayload::Duration { nanos }) => *nanos == 0,
                _ => return Err(VmError::TypeMismatch("expected Duration")),
            };
            push!(WideValue::Int(i32::from(z)));
        }
        PureJdkOp::DurationIsNegative => {
            let dh = pop_ref_handle!("Duration.isNegative on null");
            let neg = match arena.get(dh) {
                Some(ArenaPayload::Duration { nanos }) => *nanos < 0,
                _ => return Err(VmError::TypeMismatch("expected Duration")),
            };
            push!(WideValue::Int(i32::from(neg)));
        }
        PureJdkOp::TimeUnitToUnit(dst_scale) => {
            let amount = match pop!() {
                WideValue::Long(v) => v,
                _ => return Err(VmError::TypeMismatch("TimeUnit.to* requires long")),
            };
            let uh = pop_ref_handle!("TimeUnit.to* on null");
            let src_scale = time_unit_scale(arena.get(uh))?;
            let out = (i128::from(amount).saturating_mul(src_scale) / dst_scale)
                .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
            push!(WideValue::Long(out));
        }
        PureJdkOp::TimeUnitConvert => {
            let src_h = pop_ref_handle!("TimeUnit.convert null source unit");
            let amount = match pop!() {
                WideValue::Long(v) => v,
                _ => return Err(VmError::TypeMismatch("TimeUnit.convert requires long")),
            };
            let dst_h = pop_ref_handle!("TimeUnit.convert null target unit");
            let src_scale = time_unit_scale(arena.get(src_h))?;
            let dst_scale = time_unit_scale(arena.get(dst_h))?;
            let out = (i128::from(amount).saturating_mul(src_scale) / dst_scale)
                .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
            push!(WideValue::Long(out));
        }
        PureJdkOp::UtilAllOf => {
            let list_val = pop!();
            let preds = extract_collection_items(&list_val, arena)?;
            let h = arena.alloc_lambda(
                "java/util/function/Predicate".to_string(),
                "test".to_string(),
                "$megu/builtin".to_string(),
                "pred_all_of".to_string(),
                "(Ljava/lang/Object;)Z".to_string(),
                true,
                preds,
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::UtilAnyOf => {
            let list_val = pop!();
            let preds = extract_collection_items(&list_val, arena)?;
            let h = arena.alloc_lambda(
                "java/util/function/Predicate".to_string(),
                "test".to_string(),
                "$megu/builtin".to_string(),
                "pred_any_of".to_string(),
                "(Ljava/lang/Object;)Z".to_string(),
                true,
                preds,
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::DurationToString => {
            let dh = pop_ref_handle!("Duration.toString on null");
            let nanos = match arena.get(dh) {
                Some(ArenaPayload::Duration { nanos }) => *nanos,
                _ => return Err(VmError::TypeMismatch("expected Duration")),
            };
            let secs = nanos / 1_000_000_000;
            let rem = (nanos % 1_000_000_000).abs();
            let text = if nanos == 0 {
                "PT0S".to_string()
            } else if rem == 0 {
                format!("PT{secs}S")
            } else {
                format!("PT{secs}.{}S", format!("{rem:09}").trim_end_matches('0'))
            };
            push!(WideValue::Str(text));
        }
        PureJdkOp::MathContextGetPrecision => {
            let mh = pop_ref_handle!("MathContext.getPrecision on null");
            let prec = match arena.get(mh) {
                Some(ArenaPayload::MathContext { precision, .. }) => *precision,
                _ => return Err(VmError::TypeMismatch("expected MathContext")),
            };
            push!(WideValue::Int(prec));
        }
        PureJdkOp::MathContextGetRoundingMode => {
            let mh = pop_ref_handle!("MathContext.getRoundingMode on null");
            let mode = match arena.get(mh) {
                Some(ArenaPayload::MathContext { rounding_mode, .. }) => rounding_mode.clone(),
                _ => return Err(VmError::TypeMismatch("expected MathContext")),
            };
            let tag: &'static str = match mode.as_str() {
                "UP" => "UP",
                "DOWN" => "DOWN",
                "CEILING" => "CEILING",
                "FLOOR" => "FLOOR",
                "HALF_DOWN" => "HALF_DOWN",
                "HALF_EVEN" => "HALF_EVEN",
                "UNNECESSARY" => "UNNECESSARY",
                _ => "HALF_UP",
            };
            let h = arena.alloc_const_token("java/math/RoundingMode", tag)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::Slf4jGetMarker => {
            let name_val = pop!();
            let name = extract_char_sequence(&name_val, arena)?;
            let h = arena.alloc(ArenaPayload::Object {
                class: "org/slf4j/Marker".to_string(),
                descriptor: Some("(Ljava/lang/String;)V".to_string()),
                args: vec![WideValue::Str(name)],
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::Slf4jMarkerGetName => {
            let mh = pop_ref_handle!("Marker.getName on null");
            let name_val = match arena.get(mh) {
                Some(ArenaPayload::Object { class, args, .. }) if class == "org/slf4j/Marker" => {
                    args.first().cloned().unwrap_or(WideValue::Ref(0))
                }
                _ => return Err(VmError::TypeMismatch("expected org/slf4j/Marker")),
            };
            push!(name_val);
        }
        PureJdkOp::MapEntry => {
            let val = pop!();
            let key = pop!();
            let h = arena.alloc_map_entry(key, val)?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CollectionToArrayGen => {
            let gen_fn = pop!();
            let h = pop_ref_handle!("Collection.toArray(IntFunction) receiver null");
            let items = match arena.get(h) {
                Some(ArenaPayload::List { items, .. } | ArenaPayload::Set { items, .. }) => {
                    items.clone()
                }
                _ => return Err(VmError::TypeMismatch("Collection.toArray on non-collection")),
            };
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
            .ok_or(VmError::TypeMismatch("Collection.toArray generator returned void"))?;
            let WideValue::Ref(arr_h) = arr_val else {
                return Err(VmError::TypeMismatch("Collection.toArray generator returned non-array"));
            };
            match arena.get_mut(arr_h) {
                Some(ArenaPayload::Array {
                    kind: ArrayKind::Ref,
                    elements,
                    ..
                }) => {
                    if elements.len() < items.len() {
                        *elements = items;
                    } else {
                        for (i, it) in items.into_iter().enumerate() {
                            elements[i] = it;
                        }
                    }
                }
                _ => return Err(VmError::TypeMismatch("Collection.toArray generator non-ref array")),
            }
            push!(WideValue::Ref(arr_h));
        }
        PureJdkOp::StringEscapeJava => {
            let arg = pop!();
            match arg {
                WideValue::Ref(0) => push!(WideValue::Ref(0)),
                WideValue::Str(s) => {
                    let mut out = String::with_capacity(s.len());
                    for ch in s.chars() {
                        match ch {
                            '\x08' => out.push_str("\\b"),
                            '\n' => out.push_str("\\n"),
                            '\t' => out.push_str("\\t"),
                            '\x0C' => out.push_str("\\f"),
                            '\r' => out.push_str("\\r"),
                            '"' => out.push_str("\\\""),
                            '\\' => out.push_str("\\\\"),
                            c if (c as u32) < 0x20 || (c as u32) > 0x7F => {
                                let mut buf = [0u16; 2];
                                for u in c.encode_utf16(&mut buf) {
                                    out.push_str(&format!("\\u{:04X}", u));
                                }
                            }
                            c => out.push(c),
                        }
                        if out.len() > MAX_STRING_LEN {
                            return Err(VmError::StringTooLong {
                                len: out.len(),
                                max: MAX_STRING_LEN,
                            });
                        }
                    }
                    push!(WideValue::Str(out));
                }
                _ => return Err(VmError::TypeMismatch("escapeJava expected String")),
            }
        }
        PureJdkOp::StringUnescapeJava => {
            let arg = pop!();
            match arg {
                WideValue::Ref(0) => push!(WideValue::Ref(0)),
                WideValue::Str(s) => {
                    let chars: Vec<char> = s.chars().collect();
                    let mut out = String::with_capacity(s.len());
                    let mut i = 0;
                    while i < chars.len() {
                        if chars[i] == '\\' && i + 1 < chars.len() {
                            match chars[i + 1] {
                                'b' => {
                                    out.push('\x08');
                                    i += 2;
                                }
                                'n' => {
                                    out.push('\n');
                                    i += 2;
                                }
                                't' => {
                                    out.push('\t');
                                    i += 2;
                                }
                                'f' => {
                                    out.push('\x0C');
                                    i += 2;
                                }
                                'r' => {
                                    out.push('\r');
                                    i += 2;
                                }
                                '"' => {
                                    out.push('"');
                                    i += 2;
                                }
                                '\'' => {
                                    out.push('\'');
                                    i += 2;
                                }
                                '\\' => {
                                    out.push('\\');
                                    i += 2;
                                }
                                'u' if i + 6 <= chars.len() => {
                                    let hex: String = chars[i + 2..i + 6].iter().collect();
                                    if let Ok(code) = u32::from_str_radix(&hex, 16) {
                                        if let Some(ch) = char::from_u32(code) {
                                            out.push(ch);
                                            i += 6;
                                            continue;
                                        }
                                    }
                                    out.push(chars[i]);
                                    i += 1;
                                }
                                other => {
                                    out.push(other);
                                    i += 2;
                                }
                            }
                        } else {
                            out.push(chars[i]);
                            i += 1;
                        }
                    }
                    push!(WideValue::Str(out));
                }
                _ => return Err(VmError::TypeMismatch("unescapeJava expected String")),
            }
        }
        PureJdkOp::NettyAttributeKeyValueOf1 => {
            let name = match pop!() {
                WideValue::Str(s) => s,
                _ => return Err(VmError::TypeMismatch("AttributeKey.valueOf expected String")),
            };
            let h = arena.alloc(ArenaPayload::Object {
                class: "io/netty/util/AttributeKey".to_string(),
                descriptor: Some("(Ljava/lang/String;)V".to_string()),
                args: vec![WideValue::Str(name)],
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::NettyAttributeKeyValueOf2 => {
            let name = match pop!() {
                WideValue::Str(s) => s,
                _ => {
                    return Err(VmError::TypeMismatch(
                        "AttributeKey.valueOf(Class, String) expected String",
                    ))
                }
            };
            let cls_arg = pop!();
            let prefix = match cls_arg {
                WideValue::Ref(ch) if ch != 0 => match arena.get(ch) {
                    Some(ArenaPayload::ClassToken { class }) => format!("{}#", class.replace('/', ".")),
                    _ => String::new(),
                },
                _ => String::new(),
            };
            let full = format!("{prefix}{name}");
            if full.len() > MAX_STRING_LEN {
                return Err(VmError::StringTooLong {
                    len: full.len(),
                    max: MAX_STRING_LEN,
                });
            }
            let h = arena.alloc(ArenaPayload::Object {
                class: "io/netty/util/AttributeKey".to_string(),
                descriptor: Some("(Ljava/lang/String;)V".to_string()),
                args: vec![WideValue::Str(full)],
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::NettyAttributeKeyName => {
            let kh = pop_ref_handle!("AttributeKey.name on null");
            let name_val = match arena.get(kh) {
                Some(ArenaPayload::Object { class, args, .. })
                    if class == "io/netty/util/AttributeKey" =>
                {
                    args.first().cloned().unwrap_or(WideValue::Ref(0))
                }
                _ => return Err(VmError::TypeMismatch("expected io/netty/util/AttributeKey")),
            };
            push!(name_val);
        }
        PureJdkOp::NettyAttributeKeyId => {
            let kh = pop_ref_handle!("AttributeKey.id on null");
            let id = match arena.get(kh) {
                Some(ArenaPayload::Object { class, .. })
                    if class == "io/netty/util/AttributeKey" =>
                {
                    kh as i32
                }
                _ => return Err(VmError::TypeMismatch("expected io/netty/util/AttributeKey")),
            };
            push!(WideValue::Int(id));
        }
        PureJdkOp::CodecValidate => {
            let validator = pop!();
            let recv = pop!();
            let cls = match &recv {
                WideValue::Ref(h) if *h != 0 => match arena.get(*h) {
                    Some(ArenaPayload::Codec { class, .. }) => *class,
                    _ => "com/mojang/serialization/Codec",
                },
                _ => "com/mojang/serialization/Codec",
            };
            let inner = extract_codec_desc(&recv, arena)?;
            let h = arena.alloc_codec(
                cls,
                CodecDescriptor::Xmap {
                    inner: Box::new(inner),
                    to_fn: validator.clone(),
                    from_fn: validator,
                },
            )?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::Matrix4fGetRowColumn | PureJdkOp::Matrix4fGetColRow => {
            let b = pop_int!();
            let a = pop_int!();
            let h = pop_ref_handle!("Matrix4f.get on null");
            let (col, row) = if matches!(op, PureJdkOp::Matrix4fGetRowColumn) {
                (b, a)
            } else {
                (a, b)
            };
            if !(0..=3).contains(&col) || !(0..=3).contains(&row) {
                return Err(VmError::TypeMismatch("Matrix4f index out of bounds"));
            }
            let fname = format!("m{col}{row}");
            let val = match arena.get(h) {
                Some(ArenaPayload::PoolObject { fields, .. }) => match fields.get(&fname) {
                    Some(WideValue::Float(f)) => *f,
                    None => if col == row { 1.0 } else { 0.0 },
                    _ => return Err(VmError::TypeMismatch("Matrix4f field non-float")),
                },
                _ => return Err(VmError::TypeMismatch("Matrix4f.get on non-PoolObject")),
            };
            push!(WideValue::Float(val));
        }
        PureJdkOp::Matrix4fSetRowColumn | PureJdkOp::Matrix4fSetColRow => {
            let val = match pop!() {
                WideValue::Float(f) => f,
                _ => return Err(VmError::TypeMismatch("Matrix4f.set expected float")),
            };
            let b = pop_int!();
            let a = pop_int!();
            let h = pop_ref_handle!("Matrix4f.set on null");
            let (col, row) = if matches!(op, PureJdkOp::Matrix4fSetRowColumn) {
                (b, a)
            } else {
                (a, b)
            };
            if !(0..=3).contains(&col) || !(0..=3).contains(&row) {
                return Err(VmError::TypeMismatch("Matrix4f index out of bounds"));
            }
            let fname = format!("m{col}{row}");
            match arena.get_mut(h) {
                Some(ArenaPayload::PoolObject { fields, .. }) => {
                    fields.insert(fname, WideValue::Float(val));
                }
                _ => return Err(VmError::TypeMismatch("Matrix4f.set on non-PoolObject")),
            }
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StackWalkerGetInstance => {
            let h = arena.alloc(ArenaPayload::StackWalker {
                retain_class_ref: false,
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StackWalkerGetInstanceOption => {
            let opt_h = pop_ref_handle!("StackWalker.getInstance(Option) null");
            let retain = matches!(
                arena.get(opt_h),
                Some(ArenaPayload::ConstToken {
                    class: "java/lang/StackWalker$Option",
                    tag: "RETAIN_CLASS_REFERENCE",
                })
            );
            let h = arena.alloc(ArenaPayload::StackWalker {
                retain_class_ref: retain,
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StackWalkerGetInstanceSet => {
            let set_h = pop_ref_handle!("StackWalker.getInstance(Set) null");
            let retain = match arena.get(set_h) {
                Some(ArenaPayload::Set { items, .. }) | Some(ArenaPayload::List { items, .. }) => {
                    items.iter().any(|item| match item {
                        WideValue::Ref(ih) if *ih != 0 => matches!(
                            arena.get(*ih),
                            Some(ArenaPayload::ConstToken {
                                class: "java/lang/StackWalker$Option",
                                tag: "RETAIN_CLASS_REFERENCE",
                            })
                        ),
                        _ => false,
                    })
                }
                _ => return Err(VmError::TypeMismatch("StackWalker.getInstance expected Set")),
            };
            let h = arena.alloc(ArenaPayload::StackWalker {
                retain_class_ref: retain,
            })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::StackWalkerGetCallerClass => {
            let wh = pop_ref_handle!("StackWalker.getCallerClass on null");
            let retain = match arena.get(wh) {
                Some(ArenaPayload::StackWalker { retain_class_ref }) => *retain_class_ref,
                _ => return Err(VmError::TypeMismatch("expected java/lang/StackWalker")),
            };
            if !retain {
                return Err(VmError::TypeMismatch(
                    "StackWalker.getCallerClass requires RETAIN_CLASS_REFERENCE",
                ));
            }
            let caller_cls = if arena.call_stack.len() >= 2 {
                arena.call_stack[arena.call_stack.len() - 2].clone()
            } else if let Some(top) = arena.call_stack.last() {
                top.clone()
            } else {
                caller.class_name.clone()
            };
            let ch = arena.intern_class_token(&caller_cls)?;
            push!(WideValue::Ref(ch));
        }
        PureJdkOp::ServiceLoaderLoad => {
            let cls_h = pop_ref_handle!("ServiceLoader.load(null)");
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
        PureJdkOp::ServiceLoaderFindFirst => {
            let sl_h = pop_ref_handle!("ServiceLoader.findFirst on null");
            let first = match arena.get(sl_h) {
                Some(ArenaPayload::ServiceLoader { instances, .. }) => {
                    instances.first().copied().map(WideValue::Ref)
                }
                _ => return Err(VmError::TypeMismatch("expected java/util/ServiceLoader")),
            };
            let opt_h = arena.alloc_optional(first)?;
            push!(WideValue::Ref(opt_h));
        }
        PureJdkOp::ServiceLoaderIterator => {
            let sl_h = pop_ref_handle!("ServiceLoader.iterator on null");
            let items: Vec<WideValue> = match arena.get(sl_h) {
                Some(ArenaPayload::ServiceLoader { instances, .. }) => {
                    instances.iter().copied().map(WideValue::Ref).collect()
                }
                _ => return Err(VmError::TypeMismatch("expected java/util/ServiceLoader")),
            };
            let it_h = arena.alloc_iterator(items, None)?;
            push!(WideValue::Ref(it_h));
        }
        PureJdkOp::ServiceLoaderStream => {
            let sl_h = pop_ref_handle!("ServiceLoader.stream on null");
            let pairs: Vec<(String, u32)> = match arena.get(sl_h) {
                Some(ArenaPayload::ServiceLoader { instances, .. }) => instances
                    .iter()
                    .copied()
                    .map(|h| {
                        let cls = arena
                            .get(h)
                            .map(|p| p.runtime_class().into_owned())
                            .unwrap_or_else(|| "java/lang/Object".to_string());
                        (cls, h)
                    })
                    .collect(),
                _ => return Err(VmError::TypeMismatch("expected java/util/ServiceLoader")),
            };
            let mut prov_vals = Vec::with_capacity(pairs.len());
            for (cls, inst) in pairs {
                let ph = arena.alloc(ArenaPayload::ServiceProvider {
                    class: cls,
                    instance: inst,
                })?;
                prov_vals.push(WideValue::Ref(ph));
            }
            let st_h = arena.alloc_stream(prov_vals)?;
            push!(WideValue::Ref(st_h));
        }
        PureJdkOp::ServiceLoaderProviderGet => {
            let ph = pop_ref_handle!("ServiceLoader$Provider.get on null");
            let inst = match arena.get(ph) {
                Some(ArenaPayload::ServiceProvider { instance, .. }) => *instance,
                _ => {
                    return Err(VmError::TypeMismatch(
                        "expected java/util/ServiceLoader$Provider",
                    ))
                }
            };
            push!(WideValue::Ref(inst));
        }
        PureJdkOp::ServiceLoaderProviderType => {
            let ph = pop_ref_handle!("ServiceLoader$Provider.type on null");
            let cls = match arena.get(ph) {
                Some(ArenaPayload::ServiceProvider { class, .. }) => class.clone(),
                _ => {
                    return Err(VmError::TypeMismatch(
                        "expected java/util/ServiceLoader$Provider",
                    ))
                }
            };
            let ch = arena.intern_class_token(&cls)?;
            push!(WideValue::Ref(ch));
        }
        PureJdkOp::MapOfEntries => {
            let arr_h = pop_ref_handle!("Map.ofEntries(null)");
            let entry_vals: Vec<WideValue> = match arena.get(arr_h) {
                Some(ArenaPayload::Array { elements, .. }) => elements.clone(),
                _ => return Err(VmError::TypeMismatch("Map.ofEntries expected Map$Entry[]")),
            };
            let mut entries: Vec<(WideValue, WideValue)> = Vec::with_capacity(entry_vals.len());
            for ev in entry_vals {
                let WideValue::Ref(eh) = ev else {
                    return Err(VmError::TypeMismatch("Map.ofEntries null/non-ref entry"));
                };
                if eh == 0 {
                    return Err(VmError::TypeMismatch("Map.ofEntries null entry"));
                }
                let (k, v) = match arena.get(eh) {
                    Some(ArenaPayload::MapEntry { key, value }) => (key.clone(), value.clone()),
                    _ => return Err(VmError::TypeMismatch("Map.ofEntries expected Map$Entry")),
                };
                if matches!(k, WideValue::Ref(0)) || matches!(v, WideValue::Ref(0)) {
                    return Err(VmError::TypeMismatch("Map.ofEntries rejects null key/value"));
                }
                if entries.iter().any(|(ek, _)| wide_values_equal(ek, &k, arena)) {
                    return Err(VmError::TypeMismatch("Map.ofEntries duplicate key"));
                }
                entries.push((k, v));
            }
            let mh = arena.alloc_map("java/util/HashMap", entries)?;
            push!(WideValue::Ref(mh));
        }
        PureJdkOp::CacheBuilderNewBuilder => {
            let h = arena.alloc(ArenaPayload::CacheBuilder { max_size: None })?;
            push!(WideValue::Ref(h));
        }
        PureJdkOp::CacheBuilderConfigNoop0 => {
            let bh = pop_ref_handle!("CacheBuilder config on null");
            if !matches!(arena.get(bh), Some(ArenaPayload::CacheBuilder { .. })) {
                return Err(VmError::TypeMismatch("expected CacheBuilder"));
            }
            push!(WideValue::Ref(bh));
        }
        PureJdkOp::CacheBuilderConfigNoop1 => {
            let _arg = pop!();
            let bh = pop_ref_handle!("CacheBuilder config on null");
            if !matches!(arena.get(bh), Some(ArenaPayload::CacheBuilder { .. })) {
                return Err(VmError::TypeMismatch("expected CacheBuilder"));
            }
            push!(WideValue::Ref(bh));
        }
        PureJdkOp::CacheBuilderConfigNoopLong => {
            let limit = match pop!() {
                WideValue::Long(v) => v,
                _ => return Err(VmError::TypeMismatch("CacheBuilder.maximumSize expected long")),
            };
            let bh = pop_ref_handle!("CacheBuilder.maximumSize on null");
            match arena.get_mut(bh) {
                Some(ArenaPayload::CacheBuilder { max_size }) => *max_size = Some(limit),
                _ => return Err(VmError::TypeMismatch("expected CacheBuilder")),
            }
            push!(WideValue::Ref(bh));
        }
        PureJdkOp::CacheBuilderConfigNoopLongUnit => {
            let _unit = pop!();
            let _dur = pop!();
            let bh = pop_ref_handle!("CacheBuilder.expireAfter* on null");
            if !matches!(arena.get(bh), Some(ArenaPayload::CacheBuilder { .. })) {
                return Err(VmError::TypeMismatch("expected CacheBuilder"));
            }
            push!(WideValue::Ref(bh));
        }
        PureJdkOp::CacheBuilderBuild0 => {
            let bh = pop_ref_handle!("CacheBuilder.build on null");
            if !matches!(arena.get(bh), Some(ArenaPayload::CacheBuilder { .. })) {
                return Err(VmError::TypeMismatch("expected CacheBuilder"));
            }
            let ch = arena.alloc(ArenaPayload::GuavaCache {
                entries: Vec::new(),
                loader: None,
            })?;
            push!(WideValue::Ref(ch));
        }
        PureJdkOp::CacheBuilderBuild1 => {
            let loader = pop!();
            let bh = pop_ref_handle!("CacheBuilder.build(CacheLoader) on null");
            if !matches!(arena.get(bh), Some(ArenaPayload::CacheBuilder { .. })) {
                return Err(VmError::TypeMismatch("expected CacheBuilder"));
            }
            let ch = arena.alloc(ArenaPayload::GuavaCache {
                entries: Vec::new(),
                loader: Some(loader),
            })?;
            push!(WideValue::Ref(ch));
        }
        PureJdkOp::CacheLoaderFrom => {
            let func = pop!();
            if matches!(func, WideValue::Ref(0)) {
                return Err(VmError::TypeMismatch("CacheLoader.from(null)"));
            }
            push!(func);
        }
        PureJdkOp::CacheGetIfPresent => {
            let key = pop!();
            let ch = pop_ref_handle!("Cache.getIfPresent on null");
            let found = match arena.get(ch) {
                Some(ArenaPayload::GuavaCache { entries, .. }) => entries
                    .iter()
                    .find(|(ek, _)| wide_values_equal(ek, &key, arena))
                    .map(|(_, ev)| ev.clone())
                    .unwrap_or(WideValue::Ref(0)),
                _ => return Err(VmError::TypeMismatch("expected Guava Cache")),
            };
            push!(found);
        }
        PureJdkOp::CacheGetWithCallable => {
            let callable = pop!();
            let key = pop!();
            let ch = pop_ref_handle!("Cache.get(K, Callable) on null");
            let existing = match arena.get(ch) {
                Some(ArenaPayload::GuavaCache { entries, .. }) => entries
                    .iter()
                    .find(|(ek, _)| wide_values_equal(ek, &key, arena))
                    .map(|(_, ev)| ev.clone()),
                _ => return Err(VmError::TypeMismatch("expected Guava Cache")),
            };
            if let Some(val) = existing {
                push!(val);
            } else {
                let computed = invoke_arena_lambda(
                    &callable,
                    None,
                    &[],
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?
                .unwrap_or(WideValue::Ref(0));
                match arena.get_mut(ch) {
                    Some(ArenaPayload::GuavaCache { entries, .. }) => {
                        if entries.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("Guava Cache entry cap"));
                        }
                        entries.push((key, computed.clone()));
                    }
                    _ => return Err(VmError::TypeMismatch("expected Guava Cache")),
                }
                push!(computed);
            }
        }
        PureJdkOp::CacheLoadingGet => {
            let key = pop!();
            let ch = pop_ref_handle!("LoadingCache.get on null");
            let (existing, loader_opt) = match arena.get(ch) {
                Some(ArenaPayload::GuavaCache { entries, loader }) => (
                    entries
                        .iter()
                        .find(|(ek, _)| wide_values_equal(ek, &key, arena))
                        .map(|(_, ev)| ev.clone()),
                    loader.clone(),
                ),
                _ => return Err(VmError::TypeMismatch("expected Guava LoadingCache")),
            };
            if let Some(val) = existing {
                push!(val);
            } else {
                let loader = loader_opt.ok_or(VmError::TypeMismatch(
                    "LoadingCache.get without CacheLoader",
                ))?;
                let computed = invoke_arena_lambda(
                    &loader,
                    None,
                    std::slice::from_ref(&key),
                    caller,
                    host,
                    fuel,
                    executed,
                    arena,
                    depth,
                )?
                .unwrap_or(WideValue::Ref(0));
                match arena.get_mut(ch) {
                    Some(ArenaPayload::GuavaCache { entries, .. }) => {
                        if entries.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("Guava LoadingCache entry cap"));
                        }
                        entries.push((key, computed.clone()));
                    }
                    _ => return Err(VmError::TypeMismatch("expected Guava LoadingCache")),
                }
                push!(computed);
            }
        }
        PureJdkOp::CachePut => {
            let val = pop!();
            let key = pop!();
            let ch = pop_ref_handle!("Cache.put on null");
            let pos = match arena.get(ch) {
                Some(ArenaPayload::GuavaCache { entries, .. }) => entries
                    .iter()
                    .position(|(ek, _)| wide_values_equal(ek, &key, arena)),
                _ => return Err(VmError::TypeMismatch("expected Guava Cache")),
            };
            match arena.get_mut(ch) {
                Some(ArenaPayload::GuavaCache { entries, .. }) => {
                    if let Some(idx) = pos {
                        entries[idx].1 = val;
                    } else {
                        if entries.len() >= MAX_ARENA_ARRAY_LEN {
                            return Err(VmError::ArenaExhausted("Guava Cache entry cap"));
                        }
                        entries.push((key, val));
                    }
                }
                _ => return Err(VmError::TypeMismatch("expected Guava Cache")),
            }
        }
        PureJdkOp::CachePutAll => {
            let mh = pop_ref_handle!("Cache.putAll(null)");
            let ch = pop_ref_handle!("Cache.putAll on null");
            let src_entries = match arena.get(mh) {
                Some(ArenaPayload::Map { entries, .. }) => entries.clone(),
                _ => return Err(VmError::TypeMismatch("Cache.putAll expected Map")),
            };
            for (k, v) in src_entries {
                let pos = match arena.get(ch) {
                    Some(ArenaPayload::GuavaCache { entries, .. }) => entries
                        .iter()
                        .position(|(ek, _)| wide_values_equal(ek, &k, arena)),
                    _ => return Err(VmError::TypeMismatch("expected Guava Cache")),
                };
                match arena.get_mut(ch) {
                    Some(ArenaPayload::GuavaCache { entries, .. }) => {
                        if let Some(idx) = pos {
                            entries[idx].1 = v;
                        } else {
                            if entries.len() >= MAX_ARENA_ARRAY_LEN {
                                return Err(VmError::ArenaExhausted("Guava Cache entry cap"));
                            }
                            entries.push((k, v));
                        }
                    }
                    _ => return Err(VmError::TypeMismatch("expected Guava Cache")),
                }
            }
        }
        PureJdkOp::CacheInvalidate => {
            let key = pop!();
            let ch = pop_ref_handle!("Cache.invalidate on null");
            let pos = match arena.get(ch) {
                Some(ArenaPayload::GuavaCache { entries, .. }) => entries
                    .iter()
                    .position(|(ek, _)| wide_values_equal(ek, &key, arena)),
                _ => return Err(VmError::TypeMismatch("expected Guava Cache")),
            };
            if let Some(idx) = pos {
                if let Some(ArenaPayload::GuavaCache { entries, .. }) = arena.get_mut(ch) {
                    entries.remove(idx);
                }
            }
        }
        PureJdkOp::CacheInvalidateAll0 => {
            let ch = pop_ref_handle!("Cache.invalidateAll on null");
            match arena.get_mut(ch) {
                Some(ArenaPayload::GuavaCache { entries, .. }) => entries.clear(),
                _ => return Err(VmError::TypeMismatch("expected Guava Cache")),
            }
        }
        PureJdkOp::CacheInvalidateAll1 => {
            let ih = pop_ref_handle!("Cache.invalidateAll(Iterable) null");
            let ch = pop_ref_handle!("Cache.invalidateAll on null");
            let keys: Vec<WideValue> = match arena.get(ih) {
                Some(ArenaPayload::List { items, .. }) | Some(ArenaPayload::Set { items, .. }) => {
                    items.clone()
                }
                _ => return Err(VmError::TypeMismatch("Cache.invalidateAll expected Iterable")),
            };
            for key in keys {
                let pos = match arena.get(ch) {
                    Some(ArenaPayload::GuavaCache { entries, .. }) => entries
                        .iter()
                        .position(|(ek, _)| wide_values_equal(ek, &key, arena)),
                    _ => return Err(VmError::TypeMismatch("expected Guava Cache")),
                };
                if let Some(idx) = pos {
                    if let Some(ArenaPayload::GuavaCache { entries, .. }) = arena.get_mut(ch) {
                        entries.remove(idx);
                    }
                }
            }
        }
        PureJdkOp::CacheSize => {
            let ch = pop_ref_handle!("Cache.size on null");
            let len = match arena.get(ch) {
                Some(ArenaPayload::GuavaCache { entries, .. }) => entries.len() as i64,
                _ => return Err(VmError::TypeMismatch("expected Guava Cache")),
            };
            push!(WideValue::Long(len));
        }
        PureJdkOp::CacheAsMap => {
            let ch = pop_ref_handle!("Cache.asMap on null");
            let entries = match arena.get(ch) {
                Some(ArenaPayload::GuavaCache { entries, .. }) => entries.clone(),
                _ => return Err(VmError::TypeMismatch("expected Guava Cache")),
            };
            let mh = arena.alloc_map("java/util/concurrent/ConcurrentHashMap", entries)?;
            push!(WideValue::Ref(mh));
        }
        PureJdkOp::CacheCleanUp => {
            let ch = pop_ref_handle!("Cache.cleanUp on null");
            if !matches!(arena.get(ch), Some(ArenaPayload::GuavaCache { .. })) {
                return Err(VmError::TypeMismatch("expected Guava Cache"));
            }
        }
        PureJdkOp::JomlMath(op) => {
            execute_joml_math_op(op, stack, slots, max_stack)?;
        }
        PureJdkOp::RuntimeStd(op) => {
            execute_runtime_std_op(
                op, stack, slots, max_stack, caller, host, fuel, executed, arena, depth,
            )?;
        }
        PureJdkOp::Ext(ext) => {
            return execute_ext_pure_op(ext, stack, slots, max_stack, caller, host, arena);
        }
        _ => return Err(VmError::Malformed("unhandled PureJdkOp variant")),
    }
    Ok(())
}
