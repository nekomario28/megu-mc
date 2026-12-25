// SPDX-License-Identifier: LGPL-3.0-or-later
//! The verification passes themselves: instruction-boundary checks, the operand-stack dataflow
//! proof, host-call resolution, and the dedicated-server live-offset analysis.

use super::*;

pub(super) fn verify_with_profile_inner(
    class: &ParsedClassMethods,
    name: &str,
    descriptor: &str,
    profile: WidenProfile,
    visiting: &mut BTreeSet<(String, String)>,
    pool: Option<&VerifiedClassPool>,
) -> Result<VerifiedMethod, VmError> {
    let sig = format!("{name}{descriptor}");
    let method = class
        .methods
        .iter()
        .find(|m| m.name == name && m.descriptor == descriptor)
        .ok_or(VmError::MethodNotFound(sig.clone()))?;
    if method.code.is_empty() {
        return Err(VmError::MethodHasNoCode(sig));
    }
    // JVMS §5.4.3: a method whose parameter or return descriptor mentions an
    // authoritative Dist.CLIENT-only or datagen-only class can never be invoked
    // Pillar 3: `@OnlyIn(Dist.CLIENT)` / `@Environment(EnvType.CLIENT)` annotated
    // methods or methods whose descriptor mentions a `Dist.CLIENT`-only or
    // datagen-only class can never be validly invoked on a gameplay server;
    // lower the entire body to a single fail-closed `ClientOnlyTrap`.
    if profile == WidenProfile::Wide
        && (descriptor_mentions_client_only_with_pool(descriptor, pool)
            || method_has_client_only_annotation(&method.annotations)
            || method_has_client_only_annotation(&class.class_annotations)
            || pool.is_some_and(|p| p.is_client_only_class(&class.class_name)))
    {
        return Ok(VerifiedMethod {
            class_name: class.class_name.clone(),
            super_class: if class.super_class.is_empty() {
                None
            } else {
                Some(class.super_class.clone())
            },
            name: name.to_string(),
            descriptor: descriptor.to_string(),
            max_locals: usize::from(method.max_locals),
            max_stack: usize::from(method.max_stack),
            code_length: method.code.len(),
            insns: vec![Insn::ClientOnlyTrap {
                owner: class.class_name.clone(),
                member: sig,
                pops: 0,
                push_slots: 0,
                elem_pops: 0,
                elem_push: 0,
            }],
            offsets: vec![0],
            exception_handlers: Vec::new(),
            lambda_targets: BTreeMap::new(),
            pool_closure: None,
        });
    }
    // Pillar 2: a method whose descriptor mentions a class provably absent from
    // the active dedicated-server classpath (absent optional third-party mod or
    // cross-loader Fabric intermediary) cannot be validly invoked on this server
    // (JVMS §5.3.5); lower its body to a single fail-closed `AbsentOptionalDepTrap`.
    if profile == WidenProfile::Wide
        && pool.is_some_and(|p| descriptor_mentions_absent_optional_dep(descriptor, p))
    {
        return Ok(VerifiedMethod {
            class_name: class.class_name.clone(),
            super_class: if class.super_class.is_empty() {
                None
            } else {
                Some(class.super_class.clone())
            },
            name: name.to_string(),
            descriptor: descriptor.to_string(),
            max_locals: usize::from(method.max_locals),
            max_stack: usize::from(method.max_stack),
            code_length: method.code.len(),
            insns: vec![Insn::AbsentOptionalDepTrap {
                owner: class.class_name.clone(),
                member: sig,
                pops: 0,
                push_slots: 0,
                elem_pops: 0,
                elem_push: 0,
            }],
            offsets: vec![0],
            exception_handlers: Vec::new(),
            lambda_targets: BTreeMap::new(),
            pool_closure: None,
        });
    }
    let max_code = if profile == WidenProfile::Wide {
        MAX_WIDE_CODE_LENGTH
    } else {
        MAX_CODE_LENGTH
    };
    if method.code.len() > max_code {
        return Err(VmError::CodeTooLong {
            length: method.code.len(),
            max: max_code,
        });
    }
    if usize::from(method.max_stack) > MAX_OPERAND_STACK {
        return Err(VmError::StackTooDeep {
            max_stack: usize::from(method.max_stack),
            max: MAX_OPERAND_STACK,
        });
    }
    let max_locals_cap = if profile == WidenProfile::Wide {
        MAX_WIDE_LOCAL_SLOTS
    } else {
        MAX_LOCAL_SLOTS
    };
    if usize::from(method.max_locals) > max_locals_cap {
        return Err(VmError::TooManyLocals {
            max_locals: usize::from(method.max_locals),
            max: max_locals_cap,
        });
    }

    // Pass 0 (Wide profile): Dedicated-Server dead-branch prover.
    // Proves `FMLEnvironment.dist == Dist.DEDICATED_SERVER` (`!= Dist.CLIENT`)
    // and `DatagenModLoader.isRunningDataGen() == false`, turning dead client /
    // datagen branches into unconditional `PopGoto`/`PopN` and replacing
    // unreachable dead bytecode with fail-closed `Insn::ClientOnlyTrap`.
    let code: &[u8] = &method.code;
    let (live_offsets, forced_branches) = if profile == WidenProfile::Wide {
        compute_dedicated_server_live_offsets(code, &class.cp, &method.exception_table)
    } else {
        (None, HashMap::new())
    };

    // Pass 1: linear decode. Build the instruction list and the
    // byte-offset → instruction-index boundary map in the same sweep so
    // the branch pass can prove every target lands on an instruction.
    let mut insns: Vec<Insn> = Vec::new();
    let mut offsets: Vec<usize> = Vec::new();
    let mut offset_to_index: HashMap<usize, usize> = HashMap::new();
    let mut ctx = DecodeCtx {
        code,
        cp: &class.cp,
        own_class: &class.class_name,
        bootstrap_methods: &class.bootstrap_methods,
        class_methods: &class.methods,
        profile,
        pool,
        branches: Vec::new(),
    };
    let mut pos = 0usize;
    while pos < code.len() {
        offset_to_index.insert(pos, insns.len());
        let is_dead = live_offsets
            .as_ref()
            .is_some_and(|live| !live.contains(&pos));
        if is_dead {
            let width = raw_jvm_insn_len(code, pos).ok_or(VmError::TruncatedInstruction {
                offset: pos,
            })?;
            offsets.push(pos);
            insns.push(Insn::ClientOnlyTrap {
                owner: "$megu/dead_server_branch".to_string(),
                member: "unreachable".to_string(),
                pops: 0,
                push_slots: 0,
                elem_pops: 0,
                elem_push: 0,
            });
            pos += width;
            continue;
        }
        if let Some(&always_jump) = forced_branches.get(&pos) {
            let op = code[pos];
            let pops = if op == 0x99 || op == 0x9A { 1 } else { 2 };
            let rel = i16::from_be_bytes([
                *code
                    .get(pos + 1)
                    .ok_or(VmError::TruncatedInstruction { offset: pos })?,
                *code
                    .get(pos + 2)
                    .ok_or(VmError::TruncatedInstruction { offset: pos })?,
            ]);
            offsets.push(pos);
            if always_jump {
                let target_i64 = pos as i64 + i64::from(rel);
                if target_i64 < 0 || target_i64 >= code.len() as i64 {
                    return Err(VmError::BadBranchTarget {
                        offset: pos,
                        target: target_i64,
                    });
                }
                ctx.branches.push(BranchRef {
                    at: pos,
                    slot: BranchSlot::Only,
                    target: target_i64 as usize,
                });
                insns.push(Insn::PopGoto { pops, target: 0 });
            } else {
                insns.push(Insn::PopN(pops));
            }
            pos += 3;
            continue;
        }
        // Forward branch targets are not yet decodable as instruction
        // indexes, so decode records raw byte targets; pass 2 resolves
        // them against the completed boundary map.
        let decoded = decode_insn(&mut ctx, pos).map_err(VmError::from)?;
        offsets.push(pos);
        insns.push(decoded.insn);
        pos += decoded.width;
    }
    if insns.is_empty() {
        return Err(VmError::Malformed("empty method code"));
    }

    // Pass 2: resolve recorded branch targets to instruction indexes.
    // A target outside the code array or not on an instruction boundary
    // (inside a multi-byte instruction) is a hard failure.
    for branch in &ctx.branches {
        let Some(&ti) = offset_to_index.get(&branch.target) else {
            return Err(VmError::BadBranchTarget {
                offset: branch.at,
                target: branch.target as i64,
            });
        };
        let Some(&ai) = offset_to_index.get(&branch.at) else {
            return Err(VmError::Malformed("branch offset not decoded"));
        };
        if !assign_branch(&mut insns[ai], branch.slot, ti) {
            return Err(VmError::Malformed("branch slot mismatch"));
        }
    }

    // Pass 2b: validate and resolve `Code.exception_table` handlers.
    // Narrow profile rejects exception handlers so its historical contract is
    // unchanged; wide profile verifies every handler range, target boundary,
    // and catch_type class (rejecting forbidden classes at verify time).
    let mut exception_handlers: Vec<VerifiedExceptionHandler> =
        Vec::with_capacity(method.exception_table.len());
    if !method.exception_table.is_empty() {
        if profile == WidenProfile::Narrow {
            return Err(VmError::DisallowedOpcode {
                offset: 0,
                opcode: 0xBF,
            });
        }
        if method.max_stack < 1 {
            return Err(VmError::VerifyStackOverflow { offset: 0 });
        }
        for h in &method.exception_table {
            let start_pc = usize::from(h.start_pc);
            let end_pc = usize::from(h.end_pc);
            let handler_pc = usize::from(h.handler_pc);
            if start_pc >= end_pc || end_pc > code.len() {
                return Err(VmError::Malformed("exception_table range out of bounds"));
            }
            let Some(&start_idx) = offset_to_index.get(&start_pc) else {
                return Err(VmError::BadBranchTarget {
                    offset: start_pc,
                    target: start_pc as i64,
                });
            };
            let end_idx = if end_pc == code.len() {
                insns.len()
            } else {
                let Some(&idx) = offset_to_index.get(&end_pc) else {
                    return Err(VmError::BadBranchTarget {
                        offset: start_pc,
                        target: end_pc as i64,
                    });
                };
                idx
            };
            let Some(&handler_idx) = offset_to_index.get(&handler_pc) else {
                return Err(VmError::BadBranchTarget {
                    offset: start_pc,
                    target: handler_pc as i64,
                });
            };
            if let Some(catch_cls) = h.catch_type.as_deref() {
                let handler_is_dead = live_offsets
                    .as_ref()
                    .is_some_and(|live| !live.contains(&handler_pc));
                if !handler_is_dead
                    && is_forbidden_class(catch_cls)
                    && !is_pure_in_memory_io_class(catch_cls)
                {
                    return Err(VmError::ForbiddenHostClass {
                        offset: handler_pc,
                        class: catch_cls.to_string(),
                    });
                }
            }
            if live_offsets
                .as_ref()
                .is_none_or(|live| live.contains(&handler_pc))
            {
                exception_handlers.push(VerifiedExceptionHandler {
                    start_idx,
                    end_idx,
                    handler_idx,
                    catch_type: h.catch_type.clone(),
                });
            }
        }
    }

    // Pass 2c: verify that every `ObfuscationReflectionHelper.getPrivateValue`
    // / `setPrivateValue` call uses compile-time constant Class + field name on
    // an allowlisted backed field (fail-closed on dynamic reflection!).
    if profile == WidenProfile::Wide {
        verify_constant_obf_reflection(&insns, &offsets, pool)?;
    }

    // Pass 3: dataflow stack-depth proof, in JVMS stack *slots*. Each
    // instruction gets a proven entry depth; merges must agree exactly,
    // depth must never exceed max_stack, and no path may fall off the
    // end of the code. Exception handlers enter with the caught Throwable
    // reference as the sole element on the stack (entry depth = 1).
    let mut depth: Vec<Option<usize>> = vec![None; insns.len()];
    let mut worklist: Vec<usize> = vec![0];
    depth[0] = Some(0);
    for h in &exception_handlers {
        match depth[h.handler_idx] {
            Some(prev) if prev != 1 => {
                return Err(VmError::VerifyStackMerge {
                    offset: offsets[h.handler_idx],
                    depth_a: prev,
                    depth_b: 1,
                });
            }
            Some(_) => {}
            None => {
                depth[h.handler_idx] = Some(1);
                worklist.push(h.handler_idx);
            }
        }
    }
    while let Some(pc) = worklist.pop() {
        let entry = depth[pc].ok_or(VmError::Malformed(
            "stack depth proof reached an unassigned offset",
        ))?;
        let (need, delta) = insns[pc].stack_effect();
        if entry < need {
            return Err(VmError::VerifyStackUnderflow {
                offset: offsets[pc],
            });
        }
        let exit = (entry as i32 + delta) as usize;
        if exit > usize::from(method.max_stack) {
            return Err(VmError::VerifyStackOverflow {
                offset: offsets[pc],
            });
        }
        let mut successors: Vec<usize> = Vec::with_capacity(4);
        match &insns[pc] {
            Insn::If { target, .. }
            | Insn::IfICmp { target, .. }
            | Insn::IfACmp { target, .. }
            | Insn::IfNull { target, .. } => {
                successors.push(*target);
                successors.push(pc + 1);
            }
            Insn::Goto { target } | Insn::PopGoto { target, .. } => successors.push(*target),
            Insn::TableSwitch {
                targets, default, ..
            }
            | Insn::LookupSwitch {
                targets, default, ..
            } => {
                successors.extend(targets.iter().copied());
                successors.push(*default);
            }
            _ if insns[pc].falls_through() => successors.push(pc + 1),
            _ => {}
        }
        for succ in successors {
            if succ >= insns.len() {
                return Err(VmError::VerifyFallThrough {
                    offset: offsets[pc],
                });
            }
            match depth[succ] {
                Some(prev) if prev != exit => {
                    return Err(VmError::VerifyStackMerge {
                        offset: offsets[succ],
                        depth_a: prev,
                        depth_b: exit,
                    });
                }
                Some(_) => {}
                None => {
                    depth[succ] = Some(exit);
                    worklist.push(succ);
                }
            }
        }
    }

    // Pass 4: local-slot bounds — every load/store/iinc slot (and the
    // second slot a category-2 `long`/`double` occupies) must be inside
    // the declared `max_locals`.
    for insn in &insns {
        let slot = match insn {
            Insn::ILoad(s)
            | Insn::FLoad(s)
            | Insn::ALoad(s)
            | Insn::IStore(s)
            | Insn::FStore(s)
            | Insn::AStore(s)
            | Insn::IInc { slot: s, .. } => Some((*s, 1usize)),
            Insn::LLoad(s) | Insn::DLoad(s) | Insn::LStore(s) | Insn::DStore(s) => {
                Some((*s, 2usize))
            }
            _ => None,
        };
        if let Some((s, width)) = slot {
            if s.saturating_add(width) > usize::from(method.max_locals) {
                return Err(VmError::LocalIndexOutOfBounds { index: s });
            }
        }
    }

    // Pass 5: statically verify every same-class synthetic lambda body
    // referenced by `MakeLambda` before a single instruction runs.
    // Skip dead `DistExecutor.*RunWhenOn(Dist.CLIENT, () -> ...)` client lambdas.
    let mut lambda_targets: BTreeMap<(String, String), VerifiedMethod> = BTreeMap::new();
    if profile == WidenProfile::Wide {
        let key = (method.name.clone(), method.descriptor.clone());
        visiting.insert(key.clone());
        for (idx, insn) in insns.iter().enumerate() {
            if is_dead_client_dist_executor_lambda(&insns, idx) {
                continue;
            }
            if let Insn::MakeLambda {
                impl_owner,
                impl_name,
                impl_descriptor,
                ..
            } = insn
            {
                if impl_owner == &class.class_name {
                    let target_key = (impl_name.clone(), impl_descriptor.clone());
                    if !lambda_targets.contains_key(&target_key) && !visiting.contains(&target_key)
                    {
                        let verified_target = verify_with_profile_inner(
                            class,
                            impl_name,
                            impl_descriptor,
                            profile,
                            visiting,
                            pool,
                        )?;
                        lambda_targets.insert(target_key, verified_target);
                    }
                }
            }
        }
        visiting.remove(&key);
    }

    Ok(VerifiedMethod {
        class_name: class.class_name.clone(),
        super_class: (!class.super_class.is_empty()).then(|| class.super_class.clone()),
        name: method.name.clone(),
        descriptor: method.descriptor.clone(),
        max_locals: usize::from(method.max_locals),
        max_stack: usize::from(method.max_stack),
        code_length: code.len(),
        insns,
        offsets,
        exception_handlers,
        lambda_targets,
        pool_closure: None,
    })
}

/// True when `insns[idx]` is a `MakeLambda` whose sole consumer is an
/// immediately following `DistExecutor.*RunWhenOn(Dist.CLIENT, supplier)`.
pub(super) fn is_dead_client_dist_executor_lambda(insns: &[Insn], idx: usize) -> bool {
    if idx == 0 || idx + 1 >= insns.len() {
        return false;
    }
    let prev_is_dist_client = matches!(
        &insns[idx - 1],
        Insn::GetSurfaceStatic { owner, name, .. }
            if (owner == "net/neoforged/api/distmarker/Dist"
                || owner == "net/minecraftforge/api/distmarker/Dist")
                && name == "CLIENT"
    );
    let next_is_dist_exec = matches!(
        &insns[idx + 1],
        Insn::PureJdkCall(PureJdkOp::RuntimeStd(RuntimeStdOp::DistExecutorRunWhenOn))
    );
    prev_is_dist_client && next_is_dist_exec
}

/// Raw JVMS instruction byte length at `pos` for pre-decode CFG dead-branch proving.
pub(super) fn raw_jvm_insn_len(code: &[u8], pos: usize) -> Option<usize> {
    let op = *code.get(pos)?;
    let len = match op {
        0x10 | 0x12 | 0x15..=0x19 | 0x36..=0x3A | 0xBC => 2,
        0x11
        | 0x13
        | 0x14
        | 0x84
        | 0x99..=0xA8
        | 0xB2..=0xB8
        | 0xBB
        | 0xBD
        | 0xC0
        | 0xC1
        | 0xC6
        | 0xC7 => 3,
        0xC5 => 4,
        0xB9 | 0xBA | 0xC8 | 0xC9 => 5,
        0xC4 => {
            let sub = *code.get(pos + 1)?;
            if sub == 0x84 { 6 } else { 4 }
        }
        0xAA => {
            let pad = (4 - ((pos + 1) % 4)) % 4;
            let base = pos + 1 + pad;
            let lo = i32::from_be_bytes(code.get(base + 4..base + 8)?.try_into().ok()?);
            let hi = i32::from_be_bytes(code.get(base + 8..base + 12)?.try_into().ok()?);
            if hi < lo {
                return None;
            }
            let count = (hi as i64 - lo as i64 + 1) as usize;
            (base + 12 + count.checked_mul(4)?).checked_sub(pos)?
        }
        0xAB => {
            let pad = (4 - ((pos + 1) % 4)) % 4;
            let base = pos + 1 + pad;
            let npairs = i32::from_be_bytes(code.get(base + 4..base + 8)?.try_into().ok()?);
            if npairs < 0 {
                return None;
            }
            (base + 8 + (npairs as usize).checked_mul(8)?).checked_sub(pos)?
        }
        _ => 1,
    };
    (pos + len <= code.len()).then_some(len)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ServerSymTag {
    Unknown,
    DistServer,
    DistClient,
    BoolFalse,
    BoolTrue,
}

/// Forward dedicated-server CFG reachability + forced-branch prover.
/// Returns `(Some(live_offsets), forced_branches)` when at least one branch is
/// proven constant on a dedicated server; returns `(None, empty)` otherwise so
/// normal methods pay zero overhead.
pub(super) fn compute_dedicated_server_live_offsets(
    code: &[u8],
    cp: &ConstantPool,
    exception_table: &[ParsedExceptionHandler],
) -> (Option<BTreeSet<usize>>, HashMap<usize, bool>) {
    // Fast pre-check: only run CFG abstract interpretation if the bytecode
    // contains a dist/datagen probe (`Dist`, `FMLEnvironment`, `FMLLoader`, `DatagenModLoader`).
    let mut has_probe = false;
    let mut scan = 0usize;
    while scan < code.len() {
        let Some(w) = raw_jvm_insn_len(code, scan) else {
            return (None, HashMap::new());
        };
        let op = code[scan];
        if matches!(op, 0xB2 | 0xB6 | 0xB8) && scan + 2 < code.len() {
            let idx = u16::from_be_bytes([code[scan + 1], code[scan + 2]]);
            if op == 0xB2 {
                if let Ok((cls, name, _)) = cp.field_ref(idx) {
                    if matches!(
                        (cls, name),
                        ("net/neoforged/fml/loading/FMLEnvironment", "dist")
                            | ("net/minecraftforge/fml/loading/FMLEnvironment", "dist")
                            | ("net/neoforged/api/distmarker/Dist", "CLIENT" | "DEDICATED_SERVER")
                            | ("net/minecraftforge/api/distmarker/Dist", "CLIENT" | "DEDICATED_SERVER")
                    ) {
                        has_probe = true;
                        break;
                    }
                }
            } else if let Ok((cls, name, _)) = cp.method_ref(idx) {
                if matches!(
                    (cls, name),
                    ("net/neoforged/neoforge/data/loading/DatagenModLoader", "isRunningDataGen")
                        | ("net/minecraftforge/data/loading/DatagenModLoader", "isRunningDataGen")
                        | ("net/neoforged/fml/loading/FMLLoader", "getDist")
                        | ("net/minecraftforge/fml/loading/FMLLoader", "getDist")
                ) {
                    has_probe = true;
                    break;
                }
            }
        }
        scan += w;
    }
    if !has_probe {
        return (None, HashMap::new());
    }

    let mut live: BTreeSet<usize> = BTreeSet::new();
    // `Some(true)` = every reaching path takes target; `Some(false)` = every
    // reaching path falls through; `None` = conflicting or unknown path reached.
    let mut branch_consensus: HashMap<usize, Option<bool>> = HashMap::new();
    let mut visited_states: HashMap<usize, Vec<ServerSymTag>> = HashMap::new();
    let mut worklist: std::collections::VecDeque<(usize, Vec<ServerSymTag>)> =
        std::collections::VecDeque::new();
    worklist.push_back((0, Vec::new()));

    let merge_tag = |a: ServerSymTag, b: ServerSymTag| {
        if a == b { a } else { ServerSymTag::Unknown }
    };

    let mut steps = 0usize;
    let mut activated_handlers: BTreeSet<usize> = BTreeSet::new();
    while let Some((pc, mut stk)) = worklist.pop_front() {
        steps += 1;
        if steps > 16_384 || pc >= code.len() {
            return (None, HashMap::new());
        }
        let changed = match visited_states.get_mut(&pc) {
            None => {
                visited_states.insert(pc, stk.clone());
                true
            }
            Some(prev) => {
                if prev.len() != stk.len() {
                    if prev.is_empty() {
                        stk.clear();
                        false
                    } else {
                        prev.clear();
                        stk.clear();
                        true
                    }
                } else {
                    let mut diff = false;
                    for (p, s) in prev.iter_mut().zip(stk.iter()) {
                        let m = merge_tag(*p, *s);
                        if m != *p {
                            *p = m;
                            diff = true;
                        }
                    }
                    stk = prev.clone();
                    diff
                }
            }
        };
        if !changed {
            continue;
        }
        live.insert(pc);

        // Activate any exception handler guarding this live pc.
        for (hi, h) in exception_table.iter().enumerate() {
            if pc >= usize::from(h.start_pc)
                && pc < usize::from(h.end_pc)
                && activated_handlers.insert(hi)
            {
                worklist.push_back((usize::from(h.handler_pc), vec![ServerSymTag::Unknown]));
            }
        }

        let Some(w) = raw_jvm_insn_len(code, pc) else {
            return (None, HashMap::new());
        };
        let op = code[pc];
        let next = pc + w;

        // Branch instructions with dedicated-server constant-condition proof.
        if matches!(op, 0x99 | 0x9A | 0xA5 | 0xA6) {
            let rel = i16::from_be_bytes([code[pc + 1], code[pc + 2]]);
            let target_i64 = pc as i64 + i64::from(rel);
            if target_i64 < 0 || target_i64 >= code.len() as i64 {
                return (None, HashMap::new());
            }
            let target = target_i64 as usize;
            let proven: Option<bool> = match op {
                0x99 => match stk.pop() {
                    Some(ServerSymTag::BoolFalse) => Some(true),
                    Some(ServerSymTag::BoolTrue) => Some(false),
                    _ => None,
                },
                0x9A => match stk.pop() {
                    Some(ServerSymTag::BoolFalse) => Some(false),
                    Some(ServerSymTag::BoolTrue) => Some(true),
                    _ => None,
                },
                0xA5 | 0xA6 => {
                    let b = stk.pop().unwrap_or(ServerSymTag::Unknown);
                    let a = stk.pop().unwrap_or(ServerSymTag::Unknown);
                    let eq = match (a, b) {
                        (ServerSymTag::DistServer, ServerSymTag::DistClient)
                        | (ServerSymTag::DistClient, ServerSymTag::DistServer) => Some(false),
                        (ServerSymTag::DistServer, ServerSymTag::DistServer)
                        | (ServerSymTag::DistClient, ServerSymTag::DistClient) => Some(true),
                        _ => None,
                    };
                    eq.map(|is_eq| if op == 0xA5 { is_eq } else { !is_eq })
                }
                _ => None,
            };
            let entry = branch_consensus.entry(pc).or_insert(proven);
            if *entry != proven {
                *entry = None;
            }
            match *entry {
                Some(true) => worklist.push_back((target, stk)),
                Some(false) => {
                    if next < code.len() {
                        worklist.push_back((next, stk));
                    }
                }
                None => {
                    worklist.push_back((target, stk.clone()));
                    if next < code.len() {
                        worklist.push_back((next, stk));
                    }
                }
            }
            continue;
        }

        // Unconditional / other conditional branches & switches.
        let push_rel = |wl: &mut std::collections::VecDeque<(usize, Vec<ServerSymTag>)>,
                        base_pc: usize,
                        rel: i64,
                        s: Vec<ServerSymTag>|
         -> bool {
            let Ok(tgt) = usize::try_from(base_pc as i64 + rel) else {
                return false;
            };
            if tgt >= code.len() {
                return false;
            }
            wl.push_back((tgt, s));
            true
        };
        match op {
            0xA7 => {
                let rel = i16::from_be_bytes([code[pc + 1], code[pc + 2]]);
                if !push_rel(&mut worklist, pc, i64::from(rel), stk) {
                    return (None, HashMap::new());
                }
                continue;
            }
            0xC8 => {
                let rel = i32::from_be_bytes([
                    code[pc + 1],
                    code[pc + 2],
                    code[pc + 3],
                    code[pc + 4],
                ]);
                if !push_rel(&mut worklist, pc, i64::from(rel), stk) {
                    return (None, HashMap::new());
                }
                continue;
            }
            0x9B..=0x9E | 0xC6 | 0xC7 => {
                let _ = stk.pop();
                let rel = i16::from_be_bytes([code[pc + 1], code[pc + 2]]);
                if !push_rel(&mut worklist, pc, i64::from(rel), stk.clone()) {
                    return (None, HashMap::new());
                }
                if next < code.len() {
                    worklist.push_back((next, stk));
                }
                continue;
            }
            0x9F..=0xA4 => {
                let _ = stk.pop();
                let _ = stk.pop();
                let rel = i16::from_be_bytes([code[pc + 1], code[pc + 2]]);
                if !push_rel(&mut worklist, pc, i64::from(rel), stk.clone()) {
                    return (None, HashMap::new());
                }
                if next < code.len() {
                    worklist.push_back((next, stk));
                }
                continue;
            }
            0xAA => {
                let _ = stk.pop();
                let pad = (4 - ((pc + 1) % 4)) % 4;
                let base = pc + 1 + pad;
                let def = i32::from_be_bytes([
                    code[base],
                    code[base + 1],
                    code[base + 2],
                    code[base + 3],
                ]);
                let lo = i32::from_be_bytes([
                    code[base + 4],
                    code[base + 5],
                    code[base + 6],
                    code[base + 7],
                ]);
                let hi = i32::from_be_bytes([
                    code[base + 8],
                    code[base + 9],
                    code[base + 10],
                    code[base + 11],
                ]);
                if !push_rel(&mut worklist, pc, i64::from(def), stk.clone()) {
                    return (None, HashMap::new());
                }
                for i in 0..=(hi - lo) as usize {
                    let off = base + 12 + i * 4;
                    let rel = i32::from_be_bytes([
                        code[off],
                        code[off + 1],
                        code[off + 2],
                        code[off + 3],
                    ]);
                    if !push_rel(&mut worklist, pc, i64::from(rel), stk.clone()) {
                        return (None, HashMap::new());
                    }
                }
                continue;
            }
            0xAB => {
                let _ = stk.pop();
                let pad = (4 - ((pc + 1) % 4)) % 4;
                let base = pc + 1 + pad;
                let def = i32::from_be_bytes([
                    code[base],
                    code[base + 1],
                    code[base + 2],
                    code[base + 3],
                ]);
                let npairs = i32::from_be_bytes([
                    code[base + 4],
                    code[base + 5],
                    code[base + 6],
                    code[base + 7],
                ]);
                if !push_rel(&mut worklist, pc, i64::from(def), stk.clone()) {
                    return (None, HashMap::new());
                }
                for i in 0..npairs as usize {
                    let off = base + 8 + i * 8 + 4;
                    let rel = i32::from_be_bytes([
                        code[off],
                        code[off + 1],
                        code[off + 2],
                        code[off + 3],
                    ]);
                    if !push_rel(&mut worklist, pc, i64::from(rel), stk.clone()) {
                        return (None, HashMap::new());
                    }
                }
                continue;
            }
            0xAC..=0xB1 | 0xBF => continue,
            _ => {}
        }

        // Update abstract stack conservatively for non-branch instructions.
        match op {
            0xB2 => {
                let idx = u16::from_be_bytes([code[pc + 1], code[pc + 2]]);
                let tag = match cp.field_ref(idx) {
                    Ok((
                        "net/neoforged/fml/loading/FMLEnvironment"
                        | "net/minecraftforge/fml/loading/FMLEnvironment",
                        "dist",
                        _,
                    ))
                    | Ok((
                        "net/neoforged/api/distmarker/Dist"
                        | "net/minecraftforge/api/distmarker/Dist",
                        "DEDICATED_SERVER",
                        _,
                    )) => ServerSymTag::DistServer,
                    Ok((
                        "net/neoforged/api/distmarker/Dist"
                        | "net/minecraftforge/api/distmarker/Dist",
                        "CLIENT",
                        _,
                    )) => ServerSymTag::DistClient,
                    _ => ServerSymTag::Unknown,
                };
                stk.push(tag);
            }
            0xB6..=0xB9 => {
                let idx = u16::from_be_bytes([code[pc + 1], code[pc + 2]]);
                if let Ok((cls, name, desc)) = cp.method_ref(idx) {
                    if let Some(parsed) = parse_method_descriptor(desc) {
                        for _ in 0..parsed.params.len() {
                            let _ = stk.pop();
                        }
                        let recv = if op == 0xB8 {
                            None
                        } else {
                            stk.pop()
                        };
                        if parsed.result.is_some() {
                            let out_tag = match (cls, name, recv) {
                                (
                                    "net/neoforged/api/distmarker/Dist"
                                    | "net/minecraftforge/api/distmarker/Dist",
                                    "isClient",
                                    Some(ServerSymTag::DistServer),
                                ) => ServerSymTag::BoolFalse,
                                (
                                    "net/neoforged/api/distmarker/Dist"
                                    | "net/minecraftforge/api/distmarker/Dist",
                                    "isDedicatedServer",
                                    Some(ServerSymTag::DistServer),
                                ) => ServerSymTag::BoolTrue,
                                (
                                    "net/neoforged/neoforge/data/loading/DatagenModLoader"
                                    | "net/minecraftforge/data/loading/DatagenModLoader",
                                    "isRunningDataGen",
                                    _,
                                ) => ServerSymTag::BoolFalse,
                                (
                                    "net/neoforged/fml/loading/FMLLoader"
                                    | "net/minecraftforge/fml/loading/FMLLoader",
                                    "getDist",
                                    _,
                                ) => ServerSymTag::DistServer,
                                _ => ServerSymTag::Unknown,
                            };
                            stk.push(out_tag);
                        }
                    } else {
                        stk.clear();
                    }
                } else {
                    stk.clear();
                }
            }
            0x57 => {
                let _ = stk.pop();
            }
            0x59 => {
                let t = stk.last().copied().unwrap_or(ServerSymTag::Unknown);
                stk.push(t);
            }
            0x01..=0x2D | 0xBB => stk.push(ServerSymTag::Unknown),
            0x2E..=0x35 => {
                let _ = stk.pop();
                let _ = stk.pop();
                stk.push(ServerSymTag::Unknown);
            }
            0x36..=0x4E | 0xB3 | 0xC2 | 0xC3 => {
                let _ = stk.pop();
            }
            0x4F..=0x56 => {
                let _ = stk.pop();
                let _ = stk.pop();
                let _ = stk.pop();
            }
            0xB5 => {
                let _ = stk.pop();
                let _ = stk.pop();
            }
            _ => {
                // Conservative: clear abstract knowledge for any other instruction.
                stk.clear();
            }
        }
        if next < code.len() {
            worklist.push_back((next, stk));
        }
    }

    let forced: HashMap<usize, bool> = branch_consensus
        .into_iter()
        .filter_map(|(k, v)| v.map(|b| (k, b)))
        .collect();
    if forced.is_empty() {
        (None, HashMap::new())
    } else {
        (Some(live), forced)
    }
}

/// Returns `true` iff `(target_class, field_name)` is an explicitly permitted
/// compile-time constant target of `ObfuscationReflectionHelper.get/setPrivateValue`.
/// Dynamic reflection or non-allowlisted classes ALWAYS fail closed!
pub(super) fn is_safe_constant_private_field(
    target_class: &str,
    field_name: &str,
    is_write: bool,
    pool: Option<&VerifiedClassPool>,
) -> bool {
    if is_forbidden_class(target_class) {
        return false;
    }
    if is_write {
        matches!(
            (target_class, field_name),
            ("net/minecraft/world/level/block/state/BlockBehaviour$Properties", "drops")
                | (
                    "net/minecraft/server/network/ServerGamePacketListenerImpl",
                    "aboveGroundTickCount" | "aboveGroundVehicleTickCount"
                )
        )
    } else {
        matches!(
            (target_class, field_name),
            ("net/minecraft/world/level/block/state/BlockBehaviour$Properties", "drops")
                | (
                    "net/minecraft/server/network/ServerGamePacketListenerImpl",
                    "aboveGroundTickCount" | "aboveGroundVehicleTickCount"
                )
        ) || shim_surface()
            .class(target_class)
            .is_some_and(|r| r.backing.is_backed() && r.fields.iter().any(|f| f.starts_with(&format!("{field_name}:"))))
            || pool.is_some_and(|p| p.is_at_widened_field(target_class, field_name))
    }
}

/// Prove that every `ObfuscationReflectionHelper.getPrivateValue` /
/// `setPrivateValue` call in `insns` receives compile-time constant `Class` and
/// `String` field name arguments pointing to an allowlisted safe field.
pub(super) fn verify_constant_obf_reflection(
    insns: &[Insn],
    offsets: &[usize],
    pool: Option<&VerifiedClassPool>,
) -> Result<(), VmError> {
    let mut branch_targets: BTreeSet<usize> = BTreeSet::new();
    for insn in insns {
        match insn {
            Insn::If { target, .. }
            | Insn::IfICmp { target, .. }
            | Insn::IfACmp { target, .. }
            | Insn::IfNull { target, .. }
            | Insn::Goto { target }
            | Insn::PopGoto { target, .. } => {
                branch_targets.insert(*target);
            }
            Insn::TableSwitch {
                targets, default, ..
            }
            | Insn::LookupSwitch {
                targets, default, ..
            } => {
                branch_targets.extend(targets.iter().copied());
                branch_targets.insert(*default);
            }
            _ => {}
        }
    }
    for (idx, insn) in insns.iter().enumerate() {
        let is_write = match insn {
            Insn::PureJdkCall(PureJdkOp::RuntimeStd(RuntimeStdOp::ObfReflSetPrivateValue)) => true,
            Insn::PureJdkCall(PureJdkOp::RuntimeStd(RuntimeStdOp::ObfReflGetPrivateValue)) => false,
            _ => continue,
        };
        // Field name MUST be the immediately preceding `Ldc(Str)` constant.
        let field_name = match idx.checked_sub(1).and_then(|j| insns.get(j)) {
            Some(Insn::Ldc(LdcConst::Str(s))) => s.as_str(),
            _ => {
                return Err(VmError::ForbiddenHostClass {
                    offset: offsets[idx],
                    class: "net/neoforged/fml/util/ObfuscationReflectionHelper".to_string(),
                });
            }
        };
        // Scan backward within the same basic block (max 16 instructions) for the
        // `LdcClass(target_class)` argument pushed at the start of the call.
        let mut target_class: Option<&str> = None;
        let mut j = idx.saturating_sub(1);
        let limit = idx.saturating_sub(17);
        while j > limit {
            if branch_targets.contains(&j) {
                break;
            }
            j -= 1;
            if let Insn::LdcClass(cls) = &insns[j] {
                target_class = Some(cls.as_str());
                break;
            }
            if matches!(
                insns[j],
                Insn::If { .. }
                    | Insn::IfICmp { .. }
                    | Insn::IfACmp { .. }
                    | Insn::IfNull { .. }
                    | Insn::Goto { .. }
                    | Insn::PopGoto { .. }
                    | Insn::Return
                    | Insn::IReturn
                    | Insn::AReturn
                    | Insn::AThrow
            ) {
                break;
            }
        }
        let Some(cls) = target_class else {
            return Err(VmError::ForbiddenHostClass {
                offset: offsets[idx],
                class: "net/neoforged/fml/util/ObfuscationReflectionHelper".to_string(),
            });
        };
        if !is_safe_constant_private_field(cls, field_name, is_write, pool) {
            return Err(VmError::ForbiddenHostClass {
                offset: offsets[idx],
                class: format!("ObfuscationReflectionHelper({cls}.{field_name})"),
            });
        }
    }
    Ok(())
}

/// Read one big-endian `s4` operand, failing closed past `code_length`.
pub(super) fn read_s4(code: &[u8], at: usize, pos: usize) -> DResult<i32> {
    let slice = code
        .get(pos..pos + 4)
        .ok_or_else(|| verr(VmError::TruncatedInstruction { offset: at }))?;
    Ok(i32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}
