// SPDX-License-Identifier: LGPL-3.0-or-later
//! `invoke*` and `invokedynamic` decoding: constant-pool tag checks, lambda bootstrap
//! resolution, and the fail-closed paths for unsupported call shapes.

use super::*;

/// Decode `invokedynamic` (`0xBA`) for the bounded safe bootstrap allowlist:
/// 1. `java/lang/invoke/StringConcatFactory.makeConcatWithConstants` / `makeConcat`
/// 2. `java/lang/runtime/ObjectMethods.bootstrap` (Java 21 `record` synthesis)
/// 3. `java/lang/invoke/LambdaMetafactory.metafactory` / non-serializable `altMetafactory`
///    targeting either a same-class method or an allowlisted host method.
///
/// Every other bootstrap fails closed at verification time.
pub(super) fn decode_invoke_dynamic(
    ctx: &DecodeCtx<'_>,
    at: usize,
    index: u16,
    zero_a: u8,
    zero_b: u8,
) -> DResult<Decoded> {
    if zero_a != 0 || zero_b != 0 {
        return Err(verr(VmError::Malformed(
            "invokedynamic trailing zero bytes must be 0",
        )));
    }
    let (bsm_index, cs_name, cs_desc) = ctx.cp.invoke_dynamic(index)?;
    let Some(bsm) = ctx.bootstrap_methods.get(usize::from(bsm_index)) else {
        return Err(verr(VmError::Malformed(
            "invokedynamic bootstrap_method_attr_index out of range",
        )));
    };
    let (bsm_ref_kind, bsm_ref_idx) = ctx
        .cp
        .method_handle(bsm.bootstrap_method_ref, "bootstrap method handle")?;
    if bsm_ref_kind != 6 {
        return Err(verr(VmError::UnsupportedInvokeDynamic {
            offset: at,
            bootstrap: format!("ref_kind:{bsm_ref_kind}"),
        }));
    }
    let (bsm_owner, bsm_name, _bsm_desc) = ctx.cp.method_ref(bsm_ref_idx)?;
    match (bsm_owner, bsm_name) {
        ("java/lang/invoke/StringConcatFactory", "makeConcatWithConstants") => {
            let params = parse_concat_params(cs_desc).ok_or_else(|| {
                verr(VmError::BadConstantKind {
                    offset: at,
                    ctx: "StringConcatFactory call-site descriptor",
                })
            })?;
            let Some(&recipe_idx) = bsm.arguments.first() else {
                return Err(verr(VmError::Malformed(
                    "StringConcatFactory missing recipe argument",
                )));
            };
            let recipe = ctx
                .cp
                .string_const(recipe_idx, "StringConcatFactory recipe")?
                .to_string();
            let mut static_constants = Vec::with_capacity(bsm.arguments.len().saturating_sub(1));
            for &arg_idx in bsm.arguments.iter().skip(1) {
                static_constants.push(ctx.cp.bootstrap_static_arg(arg_idx, at)?);
            }
            let dyn_slots = recipe.chars().filter(|&c| c == '\u{0001}').count();
            let static_slots = recipe.chars().filter(|&c| c == '\u{0002}').count();
            if dyn_slots != params.len() || static_slots != static_constants.len() {
                return Err(verr(VmError::Malformed(
                    "StringConcatFactory recipe placeholder count mismatch",
                )));
            }
            Ok(Decoded {
                insn: Insn::StringConcat {
                    recipe,
                    static_constants,
                    params,
                },
                width: 5,
            })
        }
        ("java/lang/invoke/StringConcatFactory", "makeConcat") => {
            let params = parse_concat_params(cs_desc).ok_or_else(|| {
                verr(VmError::BadConstantKind {
                    offset: at,
                    ctx: "StringConcatFactory.makeConcat descriptor",
                })
            })?;
            let recipe = "\u{0001}".repeat(params.len());
            Ok(Decoded {
                insn: Insn::StringConcat {
                    recipe,
                    static_constants: Vec::new(),
                    params,
                },
                width: 5,
            })
        }
        ("java/lang/runtime/ObjectMethods", "bootstrap") => {
            let op = match cs_name {
                "toString" => RecordMethodOp::ToString,
                "hashCode" => RecordMethodOp::HashCode,
                "equals" => RecordMethodOp::Equals,
                other => {
                    return Err(verr(VmError::UnsupportedInvokeDynamic {
                        offset: at,
                        bootstrap: format!("ObjectMethods.{other}"),
                    }))
                }
            };
            if bsm.arguments.len() < 2 {
                return Err(verr(VmError::Malformed(
                    "ObjectMethods.bootstrap missing record class/names",
                )));
            }
            let record_class = ctx
                .cp
                .class_name(bsm.arguments[0], "ObjectMethods record class")?;
            if record_class != ctx.own_class {
                return Err(verr(VmError::UnsupportedInvokeDynamic {
                    offset: at,
                    bootstrap: format!("ObjectMethods.bootstrap({record_class})"),
                }));
            }
            let expected_desc = match op {
                RecordMethodOp::ToString => format!("(L{record_class};)Ljava/lang/String;"),
                RecordMethodOp::HashCode => format!("(L{record_class};)I"),
                RecordMethodOp::Equals => format!("(L{record_class};Ljava/lang/Object;)Z"),
            };
            if cs_desc != expected_desc {
                return Err(verr(VmError::BadConstantKind {
                    offset: at,
                    ctx: "ObjectMethods call-site descriptor",
                }));
            }
            let names_raw = ctx
                .cp
                .string_const(bsm.arguments[1], "ObjectMethods field names")?;
            let field_names: Vec<&str> = if names_raw.is_empty() {
                Vec::new()
            } else {
                names_raw.split(';').collect()
            };
            let handle_args = &bsm.arguments[2..];
            if field_names.len() != handle_args.len() {
                return Err(verr(VmError::Malformed(
                    "ObjectMethods field name / getter count mismatch",
                )));
            }
            let mut fields = Vec::with_capacity(handle_args.len());
            for (&fname, &mh_idx) in field_names.iter().zip(handle_args.iter()) {
                let (kind, ref_idx) = ctx
                    .cp
                    .method_handle(mh_idx, "ObjectMethods getter handle")?;
                if kind != 1 {
                    return Err(verr(VmError::UnsupportedInvokeDynamic {
                        offset: at,
                        bootstrap: format!("ObjectMethods non-getField handle kind {kind}"),
                    }));
                }
                let (f_owner, f_name, f_desc) = ctx.cp.field_ref(ref_idx)?;
                if f_owner != ctx.own_class || f_name != fname {
                    return Err(verr(VmError::UnsupportedInvokeDynamic {
                        offset: at,
                        bootstrap: format!("ObjectMethods foreign field {f_owner}.{f_name}"),
                    }));
                }
                let mut pos = 0usize;
                let value_type = parse_field_type(f_desc, &mut pos).ok_or_else(|| {
                    verr(VmError::BadConstantKind {
                        offset: at,
                        ctx: "ObjectMethods field descriptor",
                    })
                })?;
                fields.push((f_name.to_string(), f_desc.to_string(), value_type));
            }
            Ok(Decoded {
                insn: Insn::RecordObjectMethod {
                    op,
                    record_class: record_class.to_string(),
                    fields,
                },
                width: 5,
            })
        }
        ("java/lang/invoke/LambdaMetafactory", "metafactory" | "altMetafactory") => {
            if bsm.arguments.len() < 3 {
                return Err(verr(VmError::Malformed(
                    "LambdaMetafactory requires at least 3 static arguments",
                )));
            }
            if bsm_name == "altMetafactory" {
                if let Some(&flags_idx) = bsm.arguments.get(3) {
                    if let CpEntry::Integer(flags) =
                        ctx.cp.entry(flags_idx, "altMetafactory flags")?
                    {
                        // Reject FLAG_SERIALIZABLE (1) to block serialization gadgets.
                        if flags & 1 != 0 {
                            return Err(verr(VmError::UnsupportedInvokeDynamic {
                                offset: at,
                                bootstrap: "LambdaMetafactory.altMetafactory(SERIALIZABLE)"
                                    .to_string(),
                            }));
                        }
                    }
                }
            }
            let _sam_method_type = ctx
                .cp
                .method_type(bsm.arguments[0], "LambdaMetafactory samMethodType")?;
            let (impl_kind, impl_ref_idx) = ctx
                .cp
                .method_handle(bsm.arguments[1], "LambdaMetafactory implMethod")?;
            let _instantiated_type = ctx
                .cp
                .method_type(bsm.arguments[2], "LambdaMetafactory instantiatedMethodType")?;
            if !(5..=9).contains(&impl_kind) {
                return Err(verr(VmError::UnsupportedInvokeDynamic {
                    offset: at,
                    bootstrap: format!("LambdaMetafactory impl ref_kind {impl_kind}"),
                }));
            }
            let (impl_owner, impl_name, impl_desc) = ctx.cp.method_ref(impl_ref_idx)?;
            if is_forbidden_class(impl_owner) {
                return Err(verr(VmError::ForbiddenHostClass {
                    offset: at,
                    class: impl_owner.to_string(),
                }));
            }
            let same_class = impl_owner == ctx.own_class
                && ctx
                    .class_methods
                    .iter()
                    .any(|m| m.name == impl_name && m.descriptor == impl_desc);
            let pool_target = ctx.pool.is_some_and(|pool| {
                pool.resolve_method_owner(impl_owner, impl_name, impl_desc)
                    .is_some()
            });
            let impl_opcode = if impl_kind == 6 { 0xB8 } else { 0xB6 };
            let pure_jdk_ref =
                PureJdkOp::resolve(impl_opcode, impl_owner, impl_name, impl_desc).is_some();
            let sam_ref = impl_kind != 6 && is_allowlisted_sam_method(impl_owner, impl_name, impl_desc);
            let ctor_ref = impl_kind == 8
                && impl_name == "<init>"
                && (arena_constructible(impl_owner, Some(impl_desc))
                    || impl_owner == ctx.own_class
                    || pool_target);
            let allowlisted_host = matches!(
                resolve_host_call(impl_owner, impl_name, impl_desc),
                HostResolution::Kind(_)
            ) || matches!(
                resolve_mod_host_call(impl_owner, impl_name, impl_desc),
                ModHostResolution::Kind(_)
            ) || pure_jdk_ref
                || sam_ref
                || ctor_ref
                || pool_target;
            if !same_class && !allowlisted_host {
                if ctx.profile == WidenProfile::Wide
                    && (is_client_or_datagen_trap_class(impl_owner)
                        || ctx
                            .pool
                            .is_some_and(|p| p.is_absent_optional_dep_class(impl_owner)))
                {
                    if let Some(parsed_cs) = parse_method_descriptor(cs_desc) {
                        let pops = parsed_cs
                            .params
                            .iter()
                            .map(|t| t.slot_width())
                            .sum::<usize>();
                        let elem_pops = parsed_cs.params.len();
                        let insn = if is_client_or_datagen_trap_class(impl_owner) {
                            Insn::ClientOnlyTrap {
                                owner: impl_owner.to_string(),
                                member: format!("{impl_name}{impl_desc}"),
                                pops,
                                push_slots: 1,
                                elem_pops,
                                elem_push: 1,
                            }
                        } else {
                            Insn::AbsentOptionalDepTrap {
                                owner: impl_owner.to_string(),
                                member: format!("{impl_name}{impl_desc}"),
                                pops,
                                push_slots: 1,
                                elem_pops,
                                elem_push: 1,
                            }
                        };
                        return Ok(Decoded { insn, width: 5 });
                    }
                }
                return Err(verr(VmError::UnsupportedInvokeDynamic {
                    offset: at,
                    bootstrap: format!(
                        "LambdaMetafactory target {impl_owner}.{impl_name}{impl_desc}"
                    ),
                }));
            }
            let sam_interface = parse_return_class(cs_desc).ok_or_else(|| {
                verr(VmError::BadConstantKind {
                    offset: at,
                    ctx: "LambdaMetafactory return interface",
                })
            })?;
            if is_forbidden_class(sam_interface) {
                return Err(verr(VmError::ForbiddenHostClass {
                    offset: at,
                    class: sam_interface.to_string(),
                }));
            }
            let parsed_cs = parse_method_descriptor(cs_desc).ok_or_else(|| {
                verr(VmError::BadConstantKind {
                    offset: at,
                    ctx: "LambdaMetafactory call-site descriptor",
                })
            })?;
            Ok(Decoded {
                insn: Insn::MakeLambda {
                    sam_interface: sam_interface.to_string(),
                    sam_method: cs_name.to_string(),
                    impl_owner: impl_owner.to_string(),
                    impl_name: impl_name.to_string(),
                    impl_descriptor: impl_desc.to_string(),
                    impl_is_static: impl_kind == 6,
                    capture_types: parsed_cs.params,
                },
                width: 5,
            })
        }
        ("java/lang/runtime/SwitchBootstraps", "typeSwitch" | "enumSwitch") => {
            let is_enum = bsm_name == "enumSwitch";
            let parsed_cs = parse_method_descriptor(cs_desc).ok_or_else(|| {
                verr(VmError::BadConstantKind {
                    offset: at,
                    ctx: "SwitchBootstraps call-site descriptor",
                })
            })?;
            if parsed_cs.params.len() != 2
                || !matches!(parsed_cs.params[0], WideType::Ref | WideType::Str)
                || parsed_cs.params[1] != WideType::Int
                || parsed_cs.result != Some(WideType::Int)
            {
                return Err(verr(VmError::BadConstantKind {
                    offset: at,
                    ctx: "SwitchBootstraps signature must be (L...;I)I",
                }));
            }
            let mut labels = Vec::with_capacity(bsm.arguments.len());
            for &arg_idx in &bsm.arguments {
                match ctx.cp.entry(arg_idx, "SwitchBootstraps label")? {
                    CpEntry::Class { name_index } => {
                        let cls = ctx.cp.utf8(*name_index, "SwitchBootstraps class label")?;
                        let base = strip_array_base_class(cls).unwrap_or(cls);
                        if is_forbidden_class(base) {
                            return Err(verr(VmError::ForbiddenHostClass {
                                offset: at,
                                class: cls.to_string(),
                            }));
                        }
                        labels.push(SwitchBootstrapLabel::Class(cls.to_string()));
                    }
                    CpEntry::Integer(v) => labels.push(SwitchBootstrapLabel::Int(*v)),
                    CpEntry::String { utf8_index } => {
                        let s = ctx.cp.utf8(*utf8_index, "SwitchBootstraps string label")?;
                        labels.push(SwitchBootstrapLabel::Str(s.to_string()));
                    }
                    _ => {
                        return Err(verr(VmError::BadConstantKind {
                            offset: at,
                            ctx: "SwitchBootstraps label must be Class/Integer/String",
                        }))
                    }
                }
            }
            Ok(Decoded {
                insn: Insn::SwitchBootstrap { is_enum, labels },
                width: 5,
            })
        }
        _ => Err(verr(VmError::UnsupportedInvokeDynamic {
            offset: at,
            bootstrap: format!("{bsm_owner}.{bsm_name}"),
        })),
    }
}

/// Resolve one `invoke*` instruction: the historical allowlist first,
/// then (widened profile only) the multi-subsystem allowlist.
pub(super) fn decode_invoke(ctx: &DecodeCtx<'_>, at: usize, opcode: u8, index: u16) -> DResult<Decoded> {
    let code = ctx.code;
    let cp = ctx.cp;
    let wide = ctx.profile == WidenProfile::Wide;
    let (class, name, descriptor) = cp.method_ref(index)?;
    let mut expected_count = None;
    let insn = match resolve_host_call(class, name, descriptor) {
        HostResolution::Kind(kind) => {
            let sig = kind.signature();
            expected_count = Some(sig.params.len() + usize::from(sig.receiver.is_some()));
            Insn::Invoke(kind)
        }
        HostResolution::Forbidden => {
            // Only explicitly allowlisted pure non-IO / non-reflective methods
            // on granular JDK owners (`Class`, `System.arraycopy`, `Array`,
            // `ByteBuffer`, in-memory `ByteArray*Stream`) are permitted in
            // widened mode; every unsafe method (`Class.forName`, `System.exit`,
            // `File`, `Files`, `Socket`, `Method.invoke`, etc.) stays forbidden.
            if wide && is_safe_granular_forbidden_owner(class) {
                if let Some(pure_op) = PureJdkOp::resolve(opcode, class, name, descriptor) {
                    expected_count = Some(pure_op.stack_effect().0);
                    Insn::PureJdkCall(pure_op)
                } else {
                    return Err(verr(VmError::ForbiddenHostClass {
                        offset: at,
                        class: class.to_string(),
                    }));
                }
            } else {
                return Err(verr(VmError::ForbiddenHostClass {
                    offset: at,
                    class: class.to_string(),
                }));
            }
        }
        other => {
            // A widened method may also call the multi-subsystem surface.
            let widened = if wide {
                match resolve_mod_host_call(class, name, descriptor) {
                    ModHostResolution::Kind(kind) => {
                        let sig = kind.signature();
                        if sig.receiver.is_some() == (opcode == 0xB8) {
                            // `invokestatic` has no receiver and an
                            // instance opcode must have one.
                            return Err(verr(VmError::HostSignatureMismatch {
                                offset: at,
                                class: class.to_string(),
                                method: name.to_string(),
                                descriptor: descriptor.to_string(),
                            }));
                        }
                        expected_count = Some(sig.elem_pops());
                        Some(Insn::InvokeMod(kind))
                    }
                    ModHostResolution::Forbidden => {
                        return Err(verr(VmError::ForbiddenHostClass {
                            offset: at,
                            class: class.to_string(),
                        }))
                    }
                    ModHostResolution::SignatureMismatch | ModHostResolution::Unknown => {
                        if opcode == 0xB6
                            && class.starts_with('[')
                            && name == "clone"
                            && descriptor == "()Ljava/lang/Object;"
                        {
                            if let Some(base) = strip_array_base_class(class) {
                                if is_forbidden_class(base) {
                                    return Err(verr(VmError::ForbiddenHostClass {
                                        offset: at,
                                        class: class.to_string(),
                                    }));
                                }
                            }
                            expected_count = Some(1);
                            Some(Insn::ArrayClone)
                        } else if let Some(pure_op) =
                            PureJdkOp::resolve(opcode, class, name, descriptor)
                        {
                            expected_count = Some(pure_op.stack_effect().0);
                            Some(Insn::PureJdkCall(pure_op))
                        } else if opcode != 0xB8 && is_allowlisted_sam_method(class, name, descriptor) {
                            let parsed = parse_method_descriptor(descriptor).ok_or_else(|| {
                                verr(VmError::BadConstantKind {
                                    offset: at,
                                    ctx: "SAM method descriptor",
                                })
                            })?;
                            expected_count = Some(
                                1 + parsed
                                    .params
                                    .iter()
                                    .map(|p| p.slot_width())
                                    .sum::<usize>(),
                            );
                            Some(Insn::InvokeSam {
                                interface: class.to_string(),
                                method: name.to_string(),
                                params: parsed.params,
                                result: parsed.result,
                            })
                        } else if is_client_or_datagen_trap_class(class) {
                            if let Some(parsed) = parse_method_descriptor(descriptor) {
                                let pops = usize::from(opcode != 0xB8)
                                    + parsed.params.iter().map(|t| t.slot_width()).sum::<usize>();
                                let push_slots = parsed.result.map_or(0, WideType::slot_width);
                                let elem_pops = usize::from(opcode != 0xB8) + parsed.params.len();
                                let elem_push = usize::from(parsed.result.is_some());
                                expected_count = Some(pops);
                                Some(Insn::ClientOnlyTrap {
                                    owner: class.to_string(),
                                    member: format!("{name}{descriptor}"),
                                    pops,
                                    push_slots,
                                    elem_pops,
                                    elem_push,
                                })
                            } else {
                                None
                            }
                        } else if ctx
                            .pool
                            .is_some_and(|p| p.is_absent_optional_dep_class(class))
                        {
                            if let Some(parsed) = parse_method_descriptor(descriptor) {
                                let pops = usize::from(opcode != 0xB8)
                                    + parsed.params.iter().map(|t| t.slot_width()).sum::<usize>();
                                let push_slots = parsed.result.map_or(0, WideType::slot_width);
                                let elem_pops = usize::from(opcode != 0xB8) + parsed.params.len();
                                let elem_push = usize::from(parsed.result.is_some());
                                expected_count = Some(pops);
                                Some(Insn::AbsentOptionalDepTrap {
                                    owner: class.to_string(),
                                    member: format!("{name}{descriptor}"),
                                    pops,
                                    push_slots,
                                    elem_pops,
                                    elem_push,
                                })
                            } else {
                                None
                            }
                        } else if let Some(pool) = ctx.pool {
                            if !is_forbidden_class(class) && pool.get(class).is_some() {
                                let call_kind = match opcode {
                                    0xB8 => PoolCallKind::Static,
                                    0xB9 => PoolCallKind::Interface,
                                    _ => PoolCallKind::Virtual,
                                };
                                let has_target = match call_kind {
                                    PoolCallKind::Static => {
                                        pool.resolve_method_owner(class, name, descriptor).is_some()
                                    }
                                    PoolCallKind::Virtual | PoolCallKind::Interface => {
                                        pool.resolve_method_owner(class, name, descriptor).is_some()
                                            || !pool
                                                .concrete_overrides(class, name, descriptor)
                                                .is_empty()
                                            || pool.get(class).is_some_and(|c| {
                                                c.annotation_methods
                                                    .iter()
                                                    .any(|(n, d)| n == name && d == descriptor)
                                            })
                                    }
                                    PoolCallKind::Special => false,
                                };
                                if has_target {
                                    if let Some(parsed) = parse_method_descriptor(descriptor) {
                                        let slot_pops = usize::from(opcode != 0xB8)
                                            + parsed
                                                .params
                                                .iter()
                                                .map(|p| p.slot_width())
                                                .sum::<usize>();
                                        expected_count = Some(slot_pops);
                                        Some(Insn::InvokePoolMethod {
                                            kind: call_kind,
                                            owner: class.to_string(),
                                            name: name.to_string(),
                                            descriptor: descriptor.to_string(),
                                            params: parsed.params,
                                            result: parsed.result,
                                        })
                                    } else {
                                        None
                                    }
                                } else if opcode != 0xB8 {
                                    if let Some(sam_iface) =
                                        resolve_inherited_sam_interface(pool, class, name, descriptor)
                                    {
                                        if let Some(parsed) = parse_method_descriptor(descriptor) {
                                            expected_count = Some(
                                                1 + parsed
                                                    .params
                                                    .iter()
                                                    .map(|p| p.slot_width())
                                                    .sum::<usize>(),
                                            );
                                            Some(Insn::InvokeSam {
                                                interface: sam_iface.to_string(),
                                                method: name.to_string(),
                                                params: parsed.params,
                                                result: parsed.result,
                                            })
                                        } else {
                                            None
                                        }
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    }
                }
            } else {
                None
            };
            match widened {
                Some(insn) => insn,
                None => match other {
                    HostResolution::SignatureMismatch => {
                        return Err(verr(VmError::HostSignatureMismatch {
                            offset: at,
                            class: class.to_string(),
                            method: name.to_string(),
                            descriptor: descriptor.to_string(),
                        }))
                    }
                    _ => {
                        return Err(verr(VmError::UnknownHostCall {
                            offset: at,
                            class: class.to_string(),
                            method: name.to_string(),
                            descriptor: descriptor.to_string(),
                        }))
                    }
                },
            }
        }
    };
    let width = if opcode == 0xB9 {
        // invokeinterface operands: indexbyte1 indexbyte2 count 0 —
        // indexes 0,1 are the u2 index above.
        let count = operand_u1_at(code, at, 2)?;
        let zero = operand_u1_at(code, at, 3)?;
        let expected = expected_count.unwrap_or(0);
        if usize::from(count) != expected || zero != 0 {
            return Err(verr(VmError::BadInterfaceCount {
                offset: at,
                count,
                expected,
            }));
        }
        5
    } else {
        3
    };
    Ok(Decoded { insn, width })
}
