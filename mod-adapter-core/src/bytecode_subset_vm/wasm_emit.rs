// SPDX-License-Identifier: LGPL-3.0-or-later
//! The lowering itself: `emit_wasm_from_verified`, the per-instruction lowering, and the
//! host-call / `megu_on_event` trampoline bindings.

use super::*;

/// Compile one verified method into a WebAssembly MVP module.
///
/// The lowering is a *state-machine dispatch loop*: every verified
/// instruction becomes one dispatch block, `local $pc` selects it with a
/// single `br_table`, and every branch writes the next pc and jumps back
/// to the dispatcher. That structure is exactly equivalent to the JVM
/// control flow the verifier already proved (every target is an
/// instruction boundary) with no relooper, no reordering, and no CFG
/// reconstruction that could change stack depth.
///
/// The JVM operand stack lives in linear memory as 8-byte bit patterns
/// (one element per 8 bytes, addressed statically from the verifier's
/// proven depth), so `pop`/`dup`/`swap` are type-agnostic 64-bit moves and
/// pushes/pops convert to and from the WASM type of the opcode. JVM
/// locals become typed WASM locals derived from the descriptor and from
/// every load/store of the method.
///
/// ## Exactness
///
/// * Integer arithmetic wraps; `idiv`/`ldiv` keep the JVMS `MIN / -1`
///   wrap (a range guard, not `div_s` overflow), and a zero divisor traps
///   — the one place a JVM exception has no WASM equivalent.
/// * `f2i`/`f2l`/`d2i`/`d2l` saturate and map NaN to zero instead of
///   trapping on out-of-range input.
/// * `fcmpl`/`fcmpg`/`dcmpl`/`dcmpg`/`lcmp` are lowered with the JVMS NaN
///   polarity.
/// * `tableswitch`/`lookupswitch` become an equality chain that assigns
///   the pc, matching the interpreter's default-target behaviour.
/// * References travel as opaque `i32` handles; `if_acmp*`/`ifnull`
///   compare those handles.
///
/// ## Fail-closed
///
/// A method that cannot be represented exactly emits nothing and returns
/// [`VmError::UnsupportedWasmLowering`]: string constants and
/// `java/lang/String`-typed host calls (no data segments are emitted),
/// mod-owned field access (no wasm memory layout for it yet), and
/// `pop2`/`dup2` (their stack layout is only known from a full type
/// inference the depth-only verifier does not perform).
///
/// ## One assumption the depth-only verifier cannot prove
///
/// The verifier proves operand-stack *depth*, not the *type* of each stack
/// element, so the lowering trusts the JVMS type discipline the bytecode
/// was compiled with (which the JVM verifier would enforce). A method that
/// leaves an `int` on a slot on one path and a `float` on the same slot on
/// another is rejected by `javac`/HotSpot but accepted here; the
/// interpreter would report [`VmError::TypeMismatch`] for it, while the
/// lowered module would read the cell with the consuming opcode's type.
/// That case cannot come from a compiled mod, and it cannot reach host
/// state: every outside effect still goes through a typed host import.
pub fn emit_wasm_from_verified(
    method: &VerifiedMethod,
    opts: &WasmEmitOptions,
) -> Result<EmittedWasmModule, VmError> {
    let descriptor = parse_method_descriptor(&method.descriptor).ok_or(
        VmError::UnsupportedWasmLowering("method descriptor cannot be parsed"),
    )?;
    if opts.export_name.is_empty() {
        return Err(VmError::Malformed("empty wasm export name"));
    }
    if !method.exception_handlers.is_empty() {
        return Err(VmError::UnsupportedWasmLowering(
            "local exception handlers run on the bounded Tier-2 bytecode VM interpreter",
        ));
    }
    let blocks = method.insns.len();
    if blocks == 0 {
        return Err(VmError::Malformed("empty method code"));
    }

    // Element depth per instruction: the operand-stack addressing the
    // memory stack uses. Merges must agree, exactly as for slots.
    let mut elem: Vec<Option<usize>> = vec![None; blocks];
    let mut worklist: Vec<usize> = vec![0];
    elem[0] = Some(0);
    while let Some(pc) = worklist.pop() {
        let entry = elem[pc].ok_or(VmError::Malformed("missing element depth"))?;
        let (need, delta) = method.insns[pc].element_effect().ok_or(
            VmError::UnsupportedWasmLowering(
                "pop2/dup2 stack form is not statically known to the depth-only verifier",
            ),
        )?;
        if entry < need {
            return Err(VmError::VerifyStackUnderflow {
                offset: method.offsets[pc],
            });
        }
        let exit = (entry as i32 + delta) as usize;
        for succ in insn_successors(&method.insns, pc) {
            if succ >= blocks {
                return Err(VmError::VerifyFallThrough {
                    offset: method.offsets[pc],
                });
            }
            match elem[succ] {
                Some(previous) if previous != exit => {
                    return Err(VmError::UnsupportedWasmLowering(
                        "stack element depth disagrees at a merge",
                    ));
                }
                Some(_) => {}
                None => {
                    elem[succ] = Some(exit);
                    worklist.push(succ);
                }
            }
        }
    }
    // Instructions the verifier proved unreachable have no entry depth;
    // their dispatch case is an `unreachable` trap, never lowered code.
    let elem_depth: Vec<Option<usize>> = elem;

    // Locals: parameters occupy the leading WASM local slots. JVM local
    // slot 0 is `this` for an instance method, which no emitted function
    // parameter carries, so the descriptor's parameters start at slot 1
    // there and at slot 0 for a static method.
    let param_base = usize::from(opts.instance_method);
    let mut locals: Vec<(usize, u32)> = Vec::new();
    let mut local_kinds: Vec<WasmKind> = Vec::new();
    let mut next_local = 0u32;
    let mut slot = param_base;
    for param in &descriptor.params {
        locals.push((slot, next_local));
        local_kinds.push(WasmKind::of(*param));
        next_local += 1;
        slot += param.slot_width();
    }
    let pc_local = next_local;
    local_kinds.push(WasmKind::I32);
    next_local += 1;
    let scratch_i32 = [next_local, next_local + 1];
    local_kinds.push(WasmKind::I32);
    local_kinds.push(WasmKind::I32);
    next_local += 2;
    let scratch_i64 = [next_local, next_local + 1];
    local_kinds.push(WasmKind::I64);
    local_kinds.push(WasmKind::I64);
    next_local += 2;
    let scratch_f32 = next_local;
    local_kinds.push(WasmKind::F32);
    next_local += 1;
    let scratch_f64 = next_local;
    local_kinds.push(WasmKind::F64);
    next_local += 1;
    for (jvm_slot, kind) in wasm_local_kinds(method, &descriptor, param_base)? {
        if locals.iter().any(|(existing, _)| *existing == jvm_slot) {
            continue;
        }
        locals.push((jvm_slot, next_local));
        local_kinds.push(WasmKind::of(kind));
        next_local += 1;
    }
    // An instance method's slot 0 is the JVM receiver, which the emitted
    // function has no parameter for. A body that reads it would silently see
    // a zero (null) handle, so that case fails closed instead: the hook
    // escalates rather than running with an invented receiver.
    if opts.instance_method && locals.iter().any(|(jvm_slot, _)| *jvm_slot == 0) {
        return Err(VmError::UnsupportedWasmLowering(
            "a lifted instance handler that reads `this` (JVM local 0) cannot be represented",
        ));
    }

    let mut emitter = WasmEmitter {
        code: Vec::new(),
        imports: Vec::new(),
        abi: opts.import_abi,
        locals,
        local_kinds,
        pc_local,
        scratch_i32,
        scratch_i64,
        scratch_f32,
        scratch_f64,
        blocks,
    };

    // Dispatch skeleton: one `block` per instruction, `br_table` selects.
    emitter.code.push(0x02); // block $exit
    emitter.code.push(0x40);
    emitter.code.push(0x03); // loop $dispatch
    emitter.code.push(0x40);
    emitter.code.push(0x02); // block $default
    emitter.code.push(0x40);
    for _ in 0..blocks {
        emitter.code.push(0x02); // block $case_i
        emitter.code.push(0x40);
    }
    emitter.code.push(0x20); // local.get $pc
    emitter.emit_u32(emitter.pc_local);
    emitter.code.push(0x0E); // br_table
    emitter.emit_u32(blocks as u32);
    for index in 0..blocks {
        emitter.emit_u32(index as u32);
    }
    emitter.emit_u32(blocks as u32);

    for (pc, depth) in elem_depth.iter().enumerate().take(blocks) {
        emitter.code.push(0x0B); // end $case_pc
        match depth {
            Some(elem) => {
                if !lower_wasm_insn(&mut emitter, method, pc, *elem)? {
                    emitter.jump_to(pc + 1, pc);
                }
            }
            None => emitter.code.push(0x00), // unreachable: trap, never dispatch
        }
    }
    emitter.code.push(0x0B); // end $default
    emitter.code.push(0x0C); // br $exit
    emitter.emit_u32(1);
    emitter.code.push(0x0B); // end $dispatch
    emitter.code.push(0x0B); // end $exit
    emitter.code.push(0x00); // unreachable (function exits via explicit `return` or traps)
    emitter.code.push(0x0B); // end function

    // Entry trampoline: the rev-3 `megu_on_event(hook_id: i32, ctx: i32) -> i32`
    // shape around the lowered method. This is the one seam that makes a
    // lifted `(L<event>;)V` NeoForge handler callable by
    // `PluginSupervisor::dispatch_event`, whose ABI shape the descriptor
    // itself can never spell.
    let trampoline = if opts.event_entry_trampoline {
        if opts.import_abi != WasmImportAbi::Rev3 {
            return Err(VmError::UnsupportedWasmLowering(
                "the megu_on_event entry trampoline requires the rev-3 import contract",
            ));
        }
        // `ctx` is bound to the handler's single event parameter; only the
        // shape the static bus lifter proves is bridgeable. The JVM receiver
        // is not passed: no emitted function parameter carries it, and a
        // handler that reads `this` fails closed at verification.
        if descriptor.params.len() != 1
            || !matches!(descriptor.params[0], WideType::Ref)
            || descriptor.result.is_some()
        {
            return Err(VmError::UnsupportedWasmLowering(
                "the megu_on_event entry trampoline needs a (L<event>;)V handler",
            ));
        }
        // The cancellation read is interned *before* the call operand is
        // emitted, because a new import shifts the lowered method's function
        // index (imports precede defined functions in the index space).
        let reports_cancellation = emitter
            .imports
            .iter()
            .any(|import| import.call.mutates_event_cancellation());
        let cancellation_index = if reports_cancellation {
            // Return the host's cancellation flag: the JVM body wrote it
            // through `host_event_cancel`/`host_event_set_i32`, and rev 3
            // reports cancellation to the supervisor as the entry status
            // (1), not merely as the host-side flag.
            let binding = HostCallKind::EventIsCanceled
                .rev3_binding()
                .map_err(VmError::UnsupportedWasmLowering)?;
            Some(emitter.import_index(
                LoweredCall::Narrow(HostCallKind::EventIsCanceled),
                binding,
            ))
        } else {
            None
        };
        let method_function_index = emitter.imports.len() as u32;
        let mut code: Vec<u8> = Vec::new();
        code.push(0x20); // local.get $ctx (the trampoline's second parameter)
        push_u32_leb(&mut code, 1);
        code.push(0x10); // call $method
        push_u32_leb(&mut code, method_function_index);
        match cancellation_index {
            Some(index) => {
                code.push(0x20); // local.get $ctx
                push_u32_leb(&mut code, 1);
                code.push(0x41); // i32.const EVENT_FIELD_CANCELLED
                push_i32_leb(&mut code, REV3_EVENT_FIELD_CANCELLED);
                code.push(0x10); // call $host_event_get_i32
                push_u32_leb(&mut code, index as u32);
            }
            None => {
                code.push(0x41); // i32.const EVENT_RESULT_ALLOW (0)
                push_i32_leb(&mut code, 0);
            }
        }
        Some(code)
    } else {
        None
    };

    // Sections.
    let mut module: Vec<u8> = Vec::new();
    module.extend_from_slice(b"\0asm");
    module.extend_from_slice(&1u32.to_le_bytes());

    let abi_version = opts.emit_abi_version_export;
    let return_kind = descriptor.result.map(WasmKind::of);
    let import_count = emitter.imports.len();
    let trampoline_present = trampoline.is_some();
    // Type 0 is the lowered method; a present trampoline takes type 1 and
    // shifts every import type index up by one.
    let import_type_base = 1 + usize::from(trampoline_present);
    let abi_type_index = import_type_base + import_count;
    // Imported functions occupy `0..import_count`; the lowered method is the
    // first defined function and the trampoline the second (when present).
    let method_function_index = import_count as u32;
    let trampoline_function_index = method_function_index + 1;
    let abi_function_index = method_function_index + 1 + u32::from(trampoline_present);

    let mut types: Vec<u8> = Vec::new();
    let type_count = 1 + usize::from(trampoline_present) + import_count + usize::from(abi_version);
    push_u32_leb(&mut types, type_count as u32);
    // Type 0: the lowered method itself.
    types.push(0x60);
    push_u32_leb(&mut types, descriptor.params.len() as u32);
    for param in &descriptor.params {
        types.push(WasmKind::of(*param).byte());
    }
    match return_kind {
        Some(kind) => {
            push_u32_leb(&mut types, 1);
            types.push(kind.byte());
        }
        None => push_u32_leb(&mut types, 0),
    }
    if trampoline_present {
        // Type 1: `megu_on_event(hook_id, ctx) -> i32`.
        types.push(0x60);
        push_u32_leb(&mut types, 2);
        types.push(WasmKind::I32.byte());
        types.push(WasmKind::I32.byte());
        push_u32_leb(&mut types, 1);
        types.push(WasmKind::I32.byte());
    }
    // Then one type per import, exactly as the bound contract declares it.
    for import in &emitter.imports {
        types.push(0x60);
        push_u32_leb(&mut types, import.binding.params.len() as u32);
        for param in &import.binding.params {
            types.push(WasmKind::of(*param).byte());
        }
        match import.binding.result {
            Some(result) => {
                push_u32_leb(&mut types, 1);
                types.push(WasmKind::of(result).byte());
            }
            None => push_u32_leb(&mut types, 0),
        }
    }
    if abi_version {
        // Type for `megu_abi_version() -> i32`.
        types.push(0x60);
        push_u32_leb(&mut types, 0);
        push_u32_leb(&mut types, 1);
        types.push(WasmKind::I32.byte());
    }
    push_section(&mut module, 1, &types);

    if import_count > 0 {
        let mut imports: Vec<u8> = Vec::new();
        push_u32_leb(&mut imports, import_count as u32);
        for (index, import) in emitter.imports.iter().enumerate() {
            push_name(&mut imports, &opts.import_module);
            push_name(&mut imports, &import.binding.import);
            imports.push(0x00); // func
            push_u32_leb(&mut imports, import_type_base as u32 + index as u32);
        }
        push_section(&mut module, 2, &imports);
    }

    let mut funcs: Vec<u8> = Vec::new();
    let function_count = 1 + usize::from(trampoline_present) + usize::from(abi_version);
    push_u32_leb(&mut funcs, function_count as u32);
    push_u32_leb(&mut funcs, 0); // the lowered method
    if trampoline_present {
        push_u32_leb(&mut funcs, 1); // the entry trampoline
    }
    if abi_version {
        push_u32_leb(&mut funcs, abi_type_index as u32);
    }
    push_section(&mut module, 3, &funcs);

    // One page of linear memory holds the operand stack (MAX_OPERAND_STACK
    // * 8 bytes at most); `memory.grow` is not needed and not offered.
    let memory: [u8; 4] = [0x01, 0x01, 0x01, 0x01];
    push_section(&mut module, 5, &memory);

    let mut exports: Vec<u8> = Vec::new();
    let mut exported_functions = Vec::new();
    push_u32_leb(&mut exports, (1 + usize::from(abi_version)) as u32);
    push_name(&mut exports, &opts.export_name);
    exports.push(0x00);
    push_u32_leb(
        &mut exports,
        if trampoline_present {
            trampoline_function_index
        } else {
            method_function_index
        },
    );
    exported_functions.push(opts.export_name.clone());
    if abi_version {
        push_name(&mut exports, "megu_abi_version");
        exports.push(0x00);
        push_u32_leb(&mut exports, abi_function_index);
        exported_functions.push("megu_abi_version".to_string());
    }
    push_section(&mut module, 7, &exports);

    // Code section: the lowered method, then the trampoline, then abi_version.
    let mut bodies: Vec<Vec<u8>> = Vec::new();
    let mut body: Vec<u8> = Vec::new();
    // Parameters are locals 0..P-1 implicitly; the declaration vector
    // lists only the locals after them.
    let mut runs: Vec<(u32, WasmKind)> = Vec::new();
    for kind in &emitter.local_kinds[descriptor.params.len()..] {
        match runs.last_mut() {
            Some((count, existing)) if *existing == *kind => *count += 1,
            _ => runs.push((1, *kind)),
        }
    }
    push_u32_leb(&mut body, runs.len() as u32);
    for (count, kind) in &runs {
        push_u32_leb(&mut body, *count);
        body.push(kind.byte());
    }
    body.extend_from_slice(&emitter.code);
    bodies.push(body);
    if let Some(code) = &trampoline {
        let mut trampoline_body: Vec<u8> = Vec::new();
        push_u32_leb(&mut trampoline_body, 0); // no declared locals
        trampoline_body.extend_from_slice(code);
        trampoline_body.push(0x0B); // end
        bodies.push(trampoline_body);
    }
    if abi_version {
        let mut version_body: Vec<u8> = Vec::new();
        push_u32_leb(&mut version_body, 0); // no locals
        version_body.push(0x41); // i32.const
        push_i32_leb(&mut version_body, 1);
        version_body.push(0x0B); // end
        bodies.push(version_body);
    }
    let mut code: Vec<u8> = Vec::new();
    push_u32_leb(&mut code, bodies.len() as u32);
    for body in &bodies {
        push_u32_leb(&mut code, body.len() as u32);
        code.extend_from_slice(body);
    }
    push_section(&mut module, 10, &code);

    let mut required_imports: Vec<String> = Vec::with_capacity(import_count);
    for import in &emitter.imports {
        if !required_imports.contains(&import.binding.import) {
            required_imports.push(import.binding.import.clone());
        }
    }
    Ok(EmittedWasmModule {
        wasm_bytes: module,
        required_imports,
        exported_functions,
        max_locals: method.max_locals as u16,
    })
}

/// Lower exactly one verified instruction into `emitter.code`.
///
/// Returns `true` when the emitted code already leaves the dispatch block
/// (a branch to another block, or a function `return`), so the caller must
/// not append the fall-through dispatch jump.
pub(super) fn lower_wasm_insn(
    emitter: &mut WasmEmitter,
    method: &VerifiedMethod,
    pc: usize,
    elem: usize,
) -> Result<bool, VmError> {
    let insn = &method.insns[pc];
    let blocks = emitter.blocks;
    let unsupported = |what: &'static str| -> Result<bool, VmError> {
        Err(VmError::UnsupportedWasmLowering(what))
    };
    match insn {
        Insn::Nop => {}
        Insn::IConst(value) => emitter.push_const_i32(elem, *value),
        Insn::FConst(value) => emitter.push_const_f32(elem, *value),
        Insn::Ldc(LdcConst::Int(value)) => emitter.push_const_i32(elem, *value),
        Insn::Ldc(LdcConst::Float(value)) => emitter.push_const_f32(elem, *value),
        Insn::Ldc(LdcConst::Str(_)) => {
            return unsupported("string constants need a data segment and are not lowered")
        }
        Insn::Ldc2(Ldc2Const::Long(value)) => emitter.push_const_i64(elem, *value),
        Insn::Ldc2(Ldc2Const::Double(value)) => emitter.push_const_f64(elem, *value),
        Insn::AConstNull => emitter.push_const_i32(elem, 0),
        Insn::ILoad(slot) | Insn::FLoad(slot) | Insn::ALoad(slot) | Insn::LLoad(slot)
        | Insn::DLoad(slot) => {
            let kind = match insn {
                Insn::ILoad(_) => WasmKind::I32,
                Insn::FLoad(_) => WasmKind::F32,
                Insn::ALoad(_) => WasmKind::I32,
                Insn::LLoad(_) => WasmKind::I64,
                _ => WasmKind::F64,
            };
            let local = emitter
                .local_of(*slot)
                .ok_or(VmError::UnsupportedWasmLowering(
                    "local slot has no WASM local",
                ))?;
            emitter.begin_result(elem);
            emitter.code.push(0x20); // local.get
            emitter.emit_u32(local);
            emitter.end_result(elem, kind);
        }
        Insn::IStore(slot) | Insn::FStore(slot) | Insn::AStore(slot) | Insn::LStore(slot)
        | Insn::DStore(slot) => {
            let kind = match insn {
                Insn::IStore(_) => WasmKind::I32,
                Insn::FStore(_) => WasmKind::F32,
                Insn::AStore(_) => WasmKind::I32,
                Insn::LStore(_) => WasmKind::I64,
                _ => WasmKind::F64,
            };
            let local = emitter
                .local_of(*slot)
                .ok_or(VmError::UnsupportedWasmLowering(
                    "local slot has no WASM local",
                ))?;
            if elem == 0 {
                return Err(VmError::VerifyStackUnderflow {
                    offset: method.offsets[pc],
                });
            }
            emitter.load(elem - 1, kind);
            emitter.code.push(0x21); // local.set
            emitter.emit_u32(local);
        }
        Insn::Pop => {}
        Insn::Dup => {
            emitter.begin_result(elem);
            emitter.load_bits(elem - 1);
            emitter.end_result(elem, WasmKind::I64);
        }
        Insn::Swap => {
            if elem < 2 {
                return Err(VmError::VerifyStackUnderflow {
                    offset: method.offsets[pc],
                });
            }
            emitter.load_bits(elem - 1);
            emitter.code.push(0x21); // local.set scratch
            emitter.emit_u32(emitter.scratch_i64[0]);
            emitter.begin_result(elem - 1);
            emitter.load_bits(elem - 2);
            emitter.end_result(elem - 1, WasmKind::I64);
            emitter.begin_result(elem - 2);
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i64[0]);
            emitter.end_result(elem - 2, WasmKind::I64);
        }
        Insn::Pop2 | Insn::Dup2 => {
            return unsupported("pop2/dup2 stack form is not statically known")
        }
        Insn::IInc { slot, delta } => {
            let local = emitter
                .local_of(*slot)
                .ok_or(VmError::UnsupportedWasmLowering(
                    "local slot has no WASM local",
                ))?;
            emitter.code.push(0x20); // local.get
            emitter.emit_u32(local);
            emitter.code.push(0x41); // i32.const
            emitter.emit_i32(*delta);
            emitter.code.push(0x6A); // i32.add
            emitter.code.push(0x21); // local.set
            emitter.emit_u32(local);
        }
        Insn::IAdd | Insn::ISub | Insn::IMul | Insn::IRem => {
            let opcode = match insn {
                Insn::IAdd => 0x6A,
                Insn::ISub => 0x6B,
                Insn::IMul => 0x6C,
                _ => 0x6F,
            };
            emitter.begin_result(elem - 2);
            emitter.load(elem - 2, WasmKind::I32);
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(opcode);
            emitter.end_result(elem - 2, WasmKind::I32);
        }
        Insn::IDiv => {
            emitter.load(elem - 2, WasmKind::I32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.scratch_i32[0]);
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.scratch_i32[1]);
            emitter.begin_result(elem - 2);
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i32[1]);
            emitter.code.push(0x41);
            emitter.emit_i32(-1);
            emitter.code.push(0x46); // i32.eq
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i32[0]);
            emitter.code.push(0x41);
            emitter.emit_i32(i32::MIN);
            emitter.code.push(0x46); // i32.eq
            emitter.code.push(0x71); // i32.and
            emitter.code.push(0x04); // if (result i32)
            emitter.code.push(0x7F);
            emitter.code.push(0x41);
            emitter.emit_i32(i32::MIN);
            emitter.code.push(0x05); // else
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i32[0]);
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i32[1]);
            emitter.code.push(0x6D); // i32.div_s
            emitter.code.push(0x0B); // end
            emitter.end_result(elem - 2, WasmKind::I32);
        }
        Insn::INeg => {
            // The MVP has no integer negation; `0 - x` is the exact
            // two's-complement result the JVM specifies.
            emitter.begin_result(elem - 1);
            emitter.code.push(0x41);
            emitter.emit_i32(0);
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(0x6B); // i32.sub
            emitter.end_result(elem - 1, WasmKind::I32);
        }
        Insn::I2F | Insn::I2D => {
            let (opcode, kind) = if matches!(insn, Insn::I2F) {
                (0xB2, WasmKind::F32) // f32.convert_i32_s
            } else {
                (0xB7, WasmKind::F64) // f64.convert_i32_s
            };
            emitter.begin_result(elem - 1);
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(opcode);
            emitter.end_result(elem - 1, kind);
        }
        Insn::FAdd | Insn::FSub | Insn::FMul | Insn::FDiv | Insn::FNeg => {
            if matches!(insn, Insn::FNeg) {
                emitter.begin_result(elem - 1);
                emitter.load(elem - 1, WasmKind::F32);
                emitter.code.push(0x8C); // f32.neg
                emitter.end_result(elem - 1, WasmKind::F32);
            } else {
                let opcode = match insn {
                    Insn::FAdd => 0x92,
                    Insn::FSub => 0x93,
                    Insn::FMul => 0x94,
                    _ => 0x95,
                };
                emitter.begin_result(elem - 2);
                emitter.load(elem - 2, WasmKind::F32);
                emitter.load(elem - 1, WasmKind::F32);
                emitter.code.push(opcode);
                emitter.end_result(elem - 2, WasmKind::F32);
            }
        }
        Insn::DAdd | Insn::DSub | Insn::DMul | Insn::DDiv | Insn::DRem | Insn::DNeg => {
            if matches!(insn, Insn::DNeg) {
                emitter.begin_result(elem - 1);
                emitter.load(elem - 1, WasmKind::F64);
                emitter.code.push(0x9A); // f64.neg
                emitter.end_result(elem - 1, WasmKind::F64);
            } else {
                let opcode = match insn {
                    Insn::DAdd => 0xA0,
                    Insn::DSub => 0xA1,
                    Insn::DMul => 0xA2,
                    Insn::DDiv => 0xA3,
                    // JVMS `drem` is fmod, which the MVP has no direct
                    // opcode for; a call-based remainder is not emitted.
                    _ => {
                        return unsupported(
                            "drem has no WebAssembly MVP opcode (only div/rem of integers exist)",
                        )
                    }
                };
                emitter.begin_result(elem - 2);
                emitter.load(elem - 2, WasmKind::F64);
                emitter.load(elem - 1, WasmKind::F64);
                emitter.code.push(opcode);
                emitter.end_result(elem - 2, WasmKind::F64);
            }
        }
        Insn::LAdd | Insn::LSub | Insn::LMul | Insn::LAnd | Insn::LOr | Insn::LXor
        | Insn::LRem => {
            let opcode = match insn {
                Insn::LAdd => 0x7C,
                Insn::LSub => 0x7D,
                Insn::LMul => 0x7E,
                Insn::LRem => 0x81, // i64.rem_s (MIN % -1 is 0, no trap)
                Insn::LAnd => 0x83,
                Insn::LOr => 0x84,
                _ => 0x85,
            };
            emitter.begin_result(elem - 2);
            emitter.load(elem - 2, WasmKind::I64);
            emitter.load(elem - 1, WasmKind::I64);
            emitter.code.push(opcode);
            emitter.end_result(elem - 2, WasmKind::I64);
        }
        Insn::LDiv => {
            emitter.load(elem - 2, WasmKind::I64);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.scratch_i64[0]);
            emitter.load(elem - 1, WasmKind::I64);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.scratch_i64[1]);
            emitter.begin_result(elem - 2);
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i64[1]);
            emitter.code.push(0x42);
            emitter.emit_i64(-1);
            emitter.code.push(0x51); // i64.eq
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i64[0]);
            emitter.code.push(0x42);
            emitter.emit_i64(i64::MIN);
            emitter.code.push(0x51); // i64.eq
            emitter.code.push(0x71); // i32.and
            emitter.code.push(0x04); // if (result i64)
            emitter.code.push(0x7E);
            emitter.code.push(0x42);
            emitter.emit_i64(i64::MIN);
            emitter.code.push(0x05);
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i64[0]);
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i64[1]);
            emitter.code.push(0x7F); // i64.div_s
            emitter.code.push(0x0B);
            emitter.end_result(elem - 2, WasmKind::I64);
        }
        Insn::LShl | Insn::LShr | Insn::LUShr => {
            let opcode = match insn {
                Insn::LShl => 0x86,
                Insn::LShr => 0x87,
                _ => 0x88,
            };
            emitter.begin_result(elem - 2);
            emitter.load(elem - 2, WasmKind::I64);
            // JVMS shift distance is an `int`, masked to six bits by the
            // i64 shift opcodes themselves.
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(0xAC); // i64.extend_i32_s
            emitter.code.push(opcode);
            emitter.end_result(elem - 2, WasmKind::I64);
        }
        Insn::LNeg => {
            emitter.begin_result(elem - 1);
            emitter.load(elem - 1, WasmKind::I64);
            emitter.code.push(0x42);
            emitter.emit_i64(0);
            emitter.code.push(0x7D); // i64.sub
            emitter.end_result(elem - 1, WasmKind::I64);
        }
        Insn::I2L | Insn::L2I | Insn::L2F | Insn::L2D | Insn::F2D | Insn::D2F => {
            let (kind, opcode) = match insn {
                Insn::I2L => (WasmKind::I64, 0xAC),   // i64.extend_i32_s
                Insn::L2I => (WasmKind::I32, 0xA7),   // i32.wrap_i64
                Insn::L2F => (WasmKind::F32, 0xB4),   // f32.convert_i64_s
                Insn::L2D => (WasmKind::F64, 0xB9),   // f64.convert_i64_s
                Insn::F2D => (WasmKind::F64, 0xBB),   // f64.promote_f32
                _ => (WasmKind::F32, 0xB6),           // f32.demote_f64
            };
            let source = match insn {
                Insn::I2L => WasmKind::I32,
                Insn::L2I | Insn::L2F | Insn::L2D => WasmKind::I64,
                Insn::F2D => WasmKind::F32,
                _ => WasmKind::F64,
            };
            emitter.begin_result(elem - 1);
            emitter.load(elem - 1, source);
            emitter.code.push(opcode);
            emitter.end_result(elem - 1, kind);
        }
        Insn::F2I | Insn::F2L | Insn::D2I | Insn::D2L => {
            // JVMS §6.5 `f2i`/`f2l`/`d2i`/`d2l`: NaN → 0, and a value out
            // of range saturates to the target's MAX/MIN. The MVP
            // `trunc_*_s` opcodes trap on exactly those inputs, so the
            // range is guarded before the truncation is reached.
            let from_f32 = matches!(insn, Insn::F2I | Insn::F2L);
            let to_i64 = matches!(insn, Insn::F2L | Insn::D2L);
            let source = if from_f32 {
                WasmKind::F32
            } else {
                WasmKind::F64
            };
            let scratch = if from_f32 {
                emitter.scratch_f32
            } else {
                emitter.scratch_f64
            };
            let result_kind = if to_i64 {
                WasmKind::I64
            } else {
                WasmKind::I32
            };
            let block_type = if to_i64 { 0x7E } else { 0x7F };
            let trunc = match (from_f32, to_i64) {
                (true, false) => 0xA8,  // i32.trunc_f32_s
                (true, true) => 0xAE,   // i64.trunc_f32_s
                (false, false) => 0xAA, // i32.trunc_f64_s
                (false, true) => 0xB0,  // i64.trunc_f64_s
            };
            let (nan_test, ge, le) = if from_f32 {
                (0x5C, 0x60, 0x5F) // f32.ne / f32.ge / f32.le
            } else {
                (0x62, 0x66, 0x65) // f64.ne / f64.ge / f64.le
            };
            let (upper, lower) = if to_i64 {
                (9223372036854775808.0, -9223372036854775808.0)
            } else {
                (2147483648.0, -2147483648.0)
            };
            emitter.load(elem - 1, source);
            emitter.code.push(0x21); // local.set scratch
            emitter.emit_u32(scratch);
            emitter.begin_result(elem - 1);
            emitter.code.push(0x20);
            emitter.emit_u32(scratch);
            emitter.code.push(0x20);
            emitter.emit_u32(scratch);
            emitter.code.push(nan_test);
            emitter.code.push(0x04); // if (result int)
            emitter.code.push(block_type);
            if to_i64 {
                emitter.code.push(0x42);
                emitter.emit_i64(0);
            } else {
                emitter.code.push(0x41);
                emitter.emit_i32(0);
            }
            emitter.code.push(0x05); // else
            emitter.code.push(0x20);
            emitter.emit_u32(scratch);
            if from_f32 {
                emitter.emit_f32_const(upper as f32);
            } else {
                emitter.emit_f64_const(upper);
            }
            emitter.code.push(ge);
            emitter.code.push(0x04); // if (result int)
            emitter.code.push(block_type);
            if to_i64 {
                emitter.code.push(0x42);
                emitter.emit_i64(i64::MAX);
            } else {
                emitter.code.push(0x41);
                emitter.emit_i32(i32::MAX);
            }
            emitter.code.push(0x05); // else
            emitter.code.push(0x20);
            emitter.emit_u32(scratch);
            if from_f32 {
                emitter.emit_f32_const(lower as f32);
            } else {
                emitter.emit_f64_const(lower);
            }
            emitter.code.push(le);
            emitter.code.push(0x04); // if (result int)
            emitter.code.push(block_type);
            if to_i64 {
                emitter.code.push(0x42);
                emitter.emit_i64(i64::MIN);
            } else {
                emitter.code.push(0x41);
                emitter.emit_i32(i32::MIN);
            }
            emitter.code.push(0x05); // else
            emitter.code.push(0x20);
            emitter.emit_u32(scratch);
            emitter.code.push(trunc);
            emitter.code.push(0x0B); // end innermost
            emitter.code.push(0x0B); // end upper-range
            emitter.code.push(0x0B); // end NaN test
            emitter.end_result(elem - 1, result_kind);
        }
        Insn::FCmpL | Insn::FCmpG | Insn::DCmpL | Insn::DCmpG => {
            let double = matches!(insn, Insn::DCmpL | Insn::DCmpG);
            let nan = if matches!(insn, Insn::FCmpL | Insn::DCmpL) {
                -1
            } else {
                1
            };
            let kind = if double { WasmKind::F64 } else { WasmKind::F32 };
            let (eq, lt, gt) = if double {
                (0x61u8, 0x63u8, 0x64u8)
            } else {
                (0x5B, 0x5D, 0x5E)
            };
            emitter.begin_result(elem - 2);
            emitter.load(elem - 2, kind);
            emitter.load(elem - 1, kind);
            emitter.code.push(lt);
            emitter.code.push(0x04); // if (result i32)
            emitter.code.push(0x7F);
            emitter.code.push(0x41);
            emitter.emit_i32(-1);
            emitter.code.push(0x05); // else
            emitter.load(elem - 2, kind);
            emitter.load(elem - 1, kind);
            emitter.code.push(gt);
            emitter.code.push(0x04); // if (result i32)
            emitter.code.push(0x7F);
            emitter.code.push(0x41);
            emitter.emit_i32(1);
            emitter.code.push(0x05);
            emitter.load(elem - 2, kind);
            emitter.load(elem - 1, kind);
            emitter.code.push(eq);
            emitter.code.push(0x04); // if (result i32)
            emitter.code.push(0x7F);
            emitter.code.push(0x41);
            emitter.emit_i32(0);
            emitter.code.push(0x05);
            emitter.code.push(0x41);
            emitter.emit_i32(nan);
            emitter.code.push(0x0B);
            emitter.code.push(0x0B);
            emitter.code.push(0x0B);
            emitter.end_result(elem - 2, WasmKind::I32);
        }
        Insn::LCmp => {
            emitter.begin_result(elem - 2);
            emitter.load(elem - 2, WasmKind::I64);
            emitter.load(elem - 1, WasmKind::I64);
            emitter.code.push(0x53); // i64.lt_s
            emitter.code.push(0x04);
            emitter.code.push(0x7F);
            emitter.code.push(0x41);
            emitter.emit_i32(-1);
            emitter.code.push(0x05);
            emitter.load(elem - 2, WasmKind::I64);
            emitter.load(elem - 1, WasmKind::I64);
            emitter.code.push(0x55); // i64.gt_s
            emitter.code.push(0x04);
            emitter.code.push(0x7F);
            emitter.code.push(0x41);
            emitter.emit_i32(1);
            emitter.code.push(0x05);
            emitter.code.push(0x41);
            emitter.emit_i32(0);
            emitter.code.push(0x0B);
            emitter.code.push(0x0B);
            emitter.end_result(elem - 2, WasmKind::I32);
        }
        Insn::If { op, target } => {
            emitter.load(elem - 1, WasmKind::I32);
            match op {
                CmpOp::Eq => emitter.code.push(0x45), // i32.eqz
                CmpOp::Ne => {
                    emitter.code.push(0x45); // i32.eqz
                    emitter.code.push(0x45); // i32.eqz — double negation
                }
                CmpOp::Lt | CmpOp::Ge | CmpOp::Gt | CmpOp::Le => {
                    emitter.code.push(0x41); // i32.const 0
                    emitter.emit_i32(0);
                    emitter.code.push(match op {
                        CmpOp::Lt => 0x48, // i32.lt_s
                        CmpOp::Ge => 0x4E, // i32.ge_s
                        CmpOp::Gt => 0x4A, // i32.gt_s
                        _ => 0x4C,         // i32.le_s
                    });
                }
            }
            emitter.code.push(0x04); // if
            emitter.code.push(0x40);
            emitter.code.push(0x41);
            emitter.emit_i32(*target as i32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            emitter.code.push(0x05); // else
            emitter.code.push(0x41);
            emitter.emit_i32(pc as i32 + 1);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            emitter.code.push(0x0B); // end
            emitter.code.push(0x0C); // br $dispatch
            emitter.emit_u32(blocks as u32 - pc as u32);
            return Ok(true);
        }
        Insn::IfICmp { op, target } => {
            emitter.load(elem - 2, WasmKind::I32);
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(match op {
                CmpOp::Eq => 0x46,
                CmpOp::Ne => 0x47,
                CmpOp::Lt => 0x48,
                CmpOp::Ge => 0x4E,
                CmpOp::Gt => 0x4A,
                CmpOp::Le => 0x4C,
            });
            emitter.code.push(0x04);
            emitter.code.push(0x40);
            emitter.code.push(0x41);
            emitter.emit_i32(*target as i32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            emitter.code.push(0x05);
            emitter.code.push(0x41);
            emitter.emit_i32(pc as i32 + 1);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            emitter.code.push(0x0B);
            emitter.code.push(0x0C);
            emitter.emit_u32(blocks as u32 - pc as u32);
            return Ok(true);
        }
        Insn::IfACmp { op, target } => {
            emitter.load(elem - 2, WasmKind::I32);
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(match op {
                CmpOp::Eq => 0x46,
                _ => 0x47,
            });
            emitter.code.push(0x04);
            emitter.code.push(0x40);
            emitter.code.push(0x41);
            emitter.emit_i32(*target as i32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            emitter.code.push(0x05);
            emitter.code.push(0x41);
            emitter.emit_i32(pc as i32 + 1);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            emitter.code.push(0x0B);
            emitter.code.push(0x0C);
            emitter.emit_u32(blocks as u32 - pc as u32);
            return Ok(true);
        }
        Insn::IfNull { target, non_null } => {
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(0x45); // i32.eqz → 1 when null
            if *non_null {
                emitter.code.push(0x45); // take when non-null
            }
            emitter.code.push(0x04);
            emitter.code.push(0x40);
            emitter.code.push(0x41);
            emitter.emit_i32(*target as i32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            emitter.code.push(0x05);
            emitter.code.push(0x41);
            emitter.emit_i32(pc as i32 + 1);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            emitter.code.push(0x0B);
            emitter.code.push(0x0C);
            emitter.emit_u32(blocks as u32 - pc as u32);
            return Ok(true);
        }
        Insn::Goto { target } => {
            emitter.jump_to(*target, pc);
            return Ok(true);
        }
        Insn::TableSwitch {
            min,
            targets,
            default,
        } => {
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.scratch_i32[0]);
            emitter.code.push(0x41);
            emitter.emit_i32(*default as i32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            for (index, target) in targets.iter().enumerate() {
                emitter.code.push(0x20);
                emitter.emit_u32(emitter.scratch_i32[0]);
                emitter.code.push(0x41);
                emitter.emit_i32(min.wrapping_add(index as i32));
                emitter.code.push(0x46); // i32.eq
                emitter.code.push(0x04);
                emitter.code.push(0x40);
                emitter.code.push(0x41);
                emitter.emit_i32(*target as i32);
                emitter.code.push(0x21);
                emitter.emit_u32(emitter.pc_local);
                emitter.code.push(0x0B);
            }
            emitter.code.push(0x0C);
            emitter.emit_u32(blocks as u32 - pc as u32);
            return Ok(true);
        }
        Insn::LookupSwitch {
            keys,
            targets,
            default,
        } => {
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.scratch_i32[0]);
            emitter.code.push(0x41);
            emitter.emit_i32(*default as i32);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.pc_local);
            for (key, target) in keys.iter().zip(targets.iter()) {
                emitter.code.push(0x20);
                emitter.emit_u32(emitter.scratch_i32[0]);
                emitter.code.push(0x41);
                emitter.emit_i32(*key);
                emitter.code.push(0x46);
                emitter.code.push(0x04);
                emitter.code.push(0x40);
                emitter.code.push(0x41);
                emitter.emit_i32(*target as i32);
                emitter.code.push(0x21);
                emitter.emit_u32(emitter.pc_local);
                emitter.code.push(0x0B);
            }
            emitter.code.push(0x0C);
            emitter.emit_u32(blocks as u32 - pc as u32);
            return Ok(true);
        }
        Insn::IShl | Insn::IShr | Insn::IUShr | Insn::IAnd | Insn::IOr | Insn::IXor => {
            let opcode = match insn {
                Insn::IShl => 0x74,  // i32.shl
                Insn::IShr => 0x75,  // i32.shr_s
                Insn::IUShr => 0x76, // i32.shr_u
                Insn::IAnd => 0x71,
                Insn::IOr => 0x72,
                _ => 0x73, // i32.xor
            };
            emitter.begin_result(elem - 2);
            emitter.load(elem - 2, WasmKind::I32);
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(opcode);
            emitter.end_result(elem - 2, WasmKind::I32);
        }
        Insn::I2B | Insn::I2C | Insn::I2S => {
            // The MVP has no sign-extension instruction, so each narrowing is
            // the JVMS arithmetic shift/mask sequence.
            emitter.begin_result(elem - 1);
            emitter.load(elem - 1, WasmKind::I32);
            match insn {
                Insn::I2B | Insn::I2S => {
                    let shift = if matches!(insn, Insn::I2B) { 24 } else { 16 };
                    emitter.code.push(0x41); // i32.const
                    emitter.emit_i32(shift);
                    emitter.code.push(0x74); // i32.shl
                    emitter.code.push(0x41);
                    emitter.emit_i32(shift);
                    emitter.code.push(0x75); // i32.shr_s
                }
                _ => {
                    emitter.code.push(0x41);
                    emitter.emit_i32(0xFFFF);
                    emitter.code.push(0x71); // i32.and
                }
            }
            emitter.end_result(elem - 1, WasmKind::I32);
        }
        Insn::FRem => {
            return unsupported(
                "frem has no WebAssembly MVP opcode (only integer div/rem exist)",
            )
        }
        Insn::DupX1 => {
            // `..., a, b` → `..., b, a, b`: three 64-bit cell moves.
            if elem < 2 {
                return Err(VmError::VerifyStackUnderflow {
                    offset: method.offsets[pc],
                });
            }
            emitter.load_bits(elem - 2);
            emitter.code.push(0x21); // local.set
            emitter.emit_u32(emitter.scratch_i64[0]);
            emitter.load_bits(elem - 1);
            emitter.code.push(0x21);
            emitter.emit_u32(emitter.scratch_i64[1]);
            emitter.begin_result(elem - 2);
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i64[1]);
            emitter.end_result(elem - 2, WasmKind::I64);
            emitter.begin_result(elem - 1);
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i64[0]);
            emitter.end_result(elem - 1, WasmKind::I64);
            emitter.begin_result(elem);
            emitter.code.push(0x20);
            emitter.emit_u32(emitter.scratch_i64[1]);
            emitter.end_result(elem, WasmKind::I64);
        }
        Insn::DupX2 | Insn::Dup2X1 | Insn::Dup2X2 => {
            return unsupported("dup_x2/dup2_x1/dup2_x2 stack form is not statically known")
        }
        Insn::NewObject { .. }
        | Insn::InvokeInit { .. }
        | Insn::InvokeSuperInit
        | Insn::InvokeEnumInit
        | Insn::AThrow => {
            return unsupported(
                "`new`/`invokespecial <init>`/`athrow` runs on the bounded Tier-2 bytecode VM \
                 interpreter instead of WASM MVP lowering",
            )
        }
        Insn::NewArray { .. }
        | Insn::MultiANewArray { .. }
        | Insn::ArrayLength
        | Insn::ArrayLoad(_)
        | Insn::ArrayStore(_)
        | Insn::ArrayClone => {
            return unsupported(
                "arena arrays run on the bounded Tier-2 bytecode VM interpreter",
            )
        }
        Insn::CheckCast { .. }
        | Insn::InstanceOf { .. }
        | Insn::StringConcat { .. }
        | Insn::RecordObjectMethod { .. }
        | Insn::MakeLambda { .. }
        | Insn::InvokeSam { .. }
        | Insn::SwitchBootstrap { .. }
        | Insn::PureJdkCall(_)
        | Insn::LdcClass(_)
        | Insn::PureConst(_)
        | Insn::ReadVec3Coord(_)
        | Insn::ReadAabbCoord(_)
        | Insn::ReadSurfaceField { .. }
        | Insn::WriteSurfaceField { .. }
        | Insn::GetSurfaceStatic { .. }
        | Insn::MonitorEnter
        | Insn::MonitorExit
        | Insn::ClientOnlyTrap { .. }
        | Insn::Tier3CallTrap { .. }
        | Insn::AbsentOptionalDepTrap { .. }
        | Insn::PopGoto { .. }
        | Insn::PopN(_) => {
            return unsupported(
                "runtime type checks / allowlisted invokedynamic run on the bounded \
                 Tier-2 bytecode VM interpreter",
            )
        }
        Insn::GetField(_)
        | Insn::PutField(_)
        | Insn::GetStatic(_)
        | Insn::PutStatic(_)
        | Insn::NewPoolObject { .. }
        | Insn::GetPoolField { .. }
        | Insn::PutPoolField { .. }
        | Insn::GetPoolStatic { .. }
        | Insn::PutPoolStatic { .. }
        | Insn::InvokePoolMethod { .. } => {
            return unsupported("mod-owned / multi-class pool operations run on the bounded Tier-2 VM interpreter")
        }
        Insn::Invoke(kind) => {
            lower_wasm_call(emitter, LoweredCall::Narrow(*kind), elem)?;
        }
        Insn::InvokeMod(kind) => {
            lower_wasm_call(emitter, LoweredCall::Mod(*kind), elem)?;
        }
        Insn::Return => {
            emitter.code.push(0x0F); // return
            return Ok(true);
        }
        Insn::IReturn => {
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(0x0F);
            return Ok(true);
        }
        Insn::FReturn => {
            emitter.load(elem - 1, WasmKind::F32);
            emitter.code.push(0x0F);
            return Ok(true);
        }
        Insn::LReturn => {
            emitter.load(elem - 1, WasmKind::I64);
            emitter.code.push(0x0F);
            return Ok(true);
        }
        Insn::DReturn => {
            emitter.load(elem - 1, WasmKind::F64);
            emitter.code.push(0x0F);
            return Ok(true);
        }
        Insn::AReturn => {
            emitter.load(elem - 1, WasmKind::I32);
            emitter.code.push(0x0F);
            return Ok(true);
        }
    }
    Ok(false)
}

/// Lower one host call according to the emitter's import contract: load the
/// arguments in the layout the contract declares, call the import, and map its
/// result back onto the JVM operand stack (store it, invert a status into a
/// JVM `boolean`, or drop a status the JVM method never sees).
pub(super) fn lower_wasm_call(
    emitter: &mut WasmEmitter,
    call: LoweredCall,
    elem: usize,
) -> Result<(), VmError> {
    let binding = call.binding(emitter.abi)?;
    // The JVM receiver/arguments (receiver first). These — not the contract
    // signature — decide which operand-stack cells the call consumes.
    let jvm_params = call.params();
    if jvm_params
        .iter()
        .chain(binding.result.iter())
        .any(|ty| *ty == WideType::Str)
    {
        return Err(VmError::UnsupportedWasmLowering(
            "string-typed host call needs a data segment and is not lowered",
        ));
    }
    if elem < jvm_params.len() {
        return Err(VmError::StackUnderflow);
    }
    if matches!(binding.layout, ImportLayout::EventField(_))
        && !matches!(jvm_params.first(), Some(WideType::Ref))
    {
        return Err(VmError::UnsupportedWasmLowering(
            "a rev-3 event field accessor needs a reference context handle",
        ));
    }
    // Interning must happen before argument loads so the import index is
    // stable in the type/import sections.
    let index = emitter.import_index(call, binding.clone());
    let base = elem - jvm_params.len();
    let mut first_argument = 0usize;
    if let ImportLayout::EventField(field_id) = binding.layout {
        // Context handle first, then the contract's field selector, then the
        // JVM argument.
        emitter.load(base, WasmKind::of(jvm_params[0]));
        emitter.code.push(0x41); // i32.const
        emitter.emit_i32(field_id);
        first_argument = 1;
    }
    for (offset, ty) in jvm_params.iter().enumerate().skip(first_argument) {
        emitter.load(base + offset, WasmKind::of(*ty));
    }
    emitter.code.push(0x10); // call
    emitter.emit_u32(index as u32);
    match (binding.result, binding.bridge) {
        (None, _) => {}
        (Some(_), ImportResultBridge::DropStatus) => {
            // The contract's status has no JVM counterpart (the method is
            // `void`); the host still observed the mutation.
            emitter.code.push(0x1A); // drop
        }
        (Some(result_ty), ImportResultBridge::Same) => {
            emitter.store_stack_value(base, WasmKind::of(result_ty));
        }
        (Some(_), ImportResultBridge::StatusAsBool) => {
            emitter.code.push(0x45); // i32.eqz — `0 == success` → `true`
            emitter.store_stack_value(base, WasmKind::I32);
        }
    }
    Ok(())
}

impl WasmEmitter {
    /// A scratch local able to hold one value of `kind`.
    pub(super) fn scratch_for(&self, kind: WasmKind) -> u32 {
        match kind {
            WasmKind::I32 => self.scratch_i32[0],
            WasmKind::I64 => self.scratch_i64[0],
            WasmKind::F32 => self.scratch_f32,
            WasmKind::F64 => self.scratch_f64,
        }
    }
}
