// SPDX-License-Identifier: LGPL-3.0-or-later
//! Unit tests: widened verifier/executor, mod-owned fields, host calls, WASM lowering, and the
//! fail-closed boundaries. The shared fixtures live here; each themed submodule holds its own
//! `#[test]` bodies and reaches them through `use super::*`.

use super::mod_host_allowlist::MOD_HOST_ALLOWLIST;
use super::shim_surface::absorb_surface_json;
use super::testkit::{ClassAssembler, MethodSpec};
use super::*;

// JVMS §6 opcodes used by the fixtures.
const NOP: u8 = 0x00;
const ICONST_0: u8 = 0x03;
const ICONST_1: u8 = 0x04;
const LCONST_1: u8 = 0x0A;
const DCONST_1: u8 = 0x0F;
const BIPUSH: u8 = 0x10;
const LDC2_W: u8 = 0x14;
const ILOAD_0: u8 = 0x1A;
const ILOAD_1: u8 = 0x1B;
const ILOAD_2: u8 = 0x1C;
const ILOAD_3: u8 = 0x1D;
const LLOAD_0: u8 = 0x1E;
const LLOAD_2: u8 = 0x20;
const ALOAD_0: u8 = 0x2A;
const ALOAD_1: u8 = 0x2B;
const ISTORE_2: u8 = 0x3D;
const ISTORE_3: u8 = 0x3E;
const LSTORE_2: u8 = 0x41;
const IADD: u8 = 0x60;
const LADD: u8 = 0x61;
const DADD: u8 = 0x63;
const LSHL: u8 = 0x79;
const LUSHR: u8 = 0x7D;
const IINC: u8 = 0x84;
const I2L: u8 = 0x85;
const I2F: u8 = 0x86;
const L2I: u8 = 0x88;
const F2I: u8 = 0x8B;
const D2I: u8 = 0x8E;
const LCMP: u8 = 0x94;
const FCMPG: u8 = 0x96;
const DCMPL: u8 = 0x97;
const DCMPG: u8 = 0x98;
const IFGE: u8 = 0x9C;
const IFLE: u8 = 0x9E;
const GOTO: u8 = 0xA7;
const IRETURN: u8 = 0xAC;
const LRETURN: u8 = 0xAD;
const DRETURN: u8 = 0xAF;
const RETURN: u8 = 0xB1;
const GETSTATIC: u8 = 0xB2;
const PUTSTATIC: u8 = 0xB3;
const GETFIELD: u8 = 0xB4;
const PUTFIELD: u8 = 0xB5;
const INVOKEVIRTUAL: u8 = 0xB6;
const INVOKESTATIC: u8 = 0xB8;
const INVOKEINTERFACE: u8 = 0xB9;
const TABLESWITCH: u8 = 0xAA;
const LOOKUPSWITCH: u8 = 0xAB;

fn bc(single: u8) -> [u8; 1] {
    [single]
}

fn code(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

fn invoke(opcode: u8, index: u16) -> [u8; 3] {
    let [hi, lo] = index.to_be_bytes();
    [opcode, hi, lo]
}

fn invokeinterface(index: u16, count: u8) -> [u8; 5] {
    let [hi, lo] = index.to_be_bytes();
    [INVOKEINTERFACE, hi, lo, count, 0]
}

fn field(opcode: u8, index: u16) -> [u8; 3] {
    let [hi, lo] = index.to_be_bytes();
    [opcode, hi, lo]
}

fn ldc2(index: u16) -> [u8; 3] {
    let [hi, lo] = index.to_be_bytes();
    [LDC2_W, hi, lo]
}

fn branch(opcode: u8, delta: i16) -> [u8; 3] {
    let [hi, lo] = delta.to_be_bytes();
    [opcode, hi, lo]
}

fn s4(value: i32) -> [u8; 4] {
    value.to_be_bytes()
}

fn parse(bytes: &[u8]) -> ParsedClassMethods {
    parse_class_methods(bytes).expect("fixture class must parse")
}

/// A widened host that answers each exercised multi-subsystem call.
#[derive(Default)]
struct WideHost {
    calls: Vec<ModHostCall>,
    entity_x: f64,
    game_time: i64,
    rng: i32,
    stack_count: i32,
    client_side: i32,
}

impl SubsetVmHost for WideHost {
    fn call(&mut self, kind: HostCallKind, _args: &[VmValue]) -> Result<Option<VmValue>, VmError> {
        Err(VmError::HostError(format!(
            "narrow call {kind:?} is not part of the wide fixture"
        )))
    }
}

impl WideSubsetVmHost for WideHost {
    fn call_wide(
        &mut self,
        kind: ModHostCall,
        args: &[WideValue],
    ) -> Result<Option<WideValue>, VmError> {
        self.calls.push(kind);
        Ok(match kind {
            ModHostCall::EntityGetPosX => Some(WideValue::Double(self.entity_x)),
            ModHostCall::LevelGetGameTime => Some(WideValue::Long(self.game_time)),
            ModHostCall::LevelIsClientSide => Some(WideValue::Int(self.client_side)),
            ModHostCall::RandomNextInt => Some(WideValue::Int(self.rng)),
            ModHostCall::ItemStackGetCount => Some(WideValue::Int(self.stack_count)),
            ModHostCall::MathClampInt => {
                let (WideValue::Int(value), WideValue::Int(low), WideValue::Int(high)) =
                    (&args[0], &args[1], &args[2])
                else {
                    return Err(VmError::HostError("clamp args".into()));
                };
                Some(WideValue::Int((*value).clamp(*low, *high)))
            }
            other => {
                return Err(VmError::HostError(format!(
                    "unexpected wide call {other:?}"
                )))
            }
        })
    }
}

fn wide_run(
    bytes: &[u8],
    name: &str,
    descriptor: &str,
    args: &[WideValue],
    host: &mut WideHost,
) -> WideVmResult {
    let class = parse(bytes);
    let method = verify_wide_method(&class, name, descriptor).expect("method must verify");
    execute_verified_wide_method(&method, args, host, DEFAULT_FUEL).expect("method must run")
}

// -------------------------------------------------------------------
// Allowlist self-consistency
// -------------------------------------------------------------------

/// Every multi-subsystem allowlist row's descriptor must parse to the
/// row's own declared signature — a mismatched row would let a caller
/// reach a host method the VM then type-checks against the wrong shape.
// -------------------------------------------------------------------
// switches
// -------------------------------------------------------------------

/// A `tableswitch` body whose prologue leaves an `int` key on the stack.
/// Default target returns 0; keys 0, 1, 2 return 10, 11, 12.
fn table_switch_body(prologue: &[u8], extra_nops: usize) -> Vec<u8> {
    let at = prologue.len() + extra_nops;
    let mut switch = vec![TABLESWITCH];
    // The default operand starts on the next 4-byte boundary measured
    // from the start of the code array (JVMS §6.5).
    while !(at + switch.len()).is_multiple_of(4) {
        switch.push(0);
    }
    let base = at + switch.len() + 24; // default + low + high + 3 offsets
    switch.extend(s4((base - at) as i32));
    switch.extend(s4(0)); // low
    switch.extend(s4(2)); // high
    for index in 0..3usize {
        switch.extend(s4((base + 2 + 3 * index - at) as i32));
    }
    let mut body = prologue.to_vec();
    body.extend((0..extra_nops).map(|_| NOP));
    body.extend(switch);
    body.extend([ICONST_0, IRETURN]);
    body.extend([BIPUSH, 10, IRETURN]);
    body.extend([BIPUSH, 11, IRETURN]);
    body.extend([BIPUSH, 12, IRETURN]);
    body
}

/// A `lookupswitch` body whose prologue leaves an `int` key on the
/// stack, matching `keys` in the given order (which must be ascending
/// for the switch to be well formed).
fn lookup_switch_body(prologue: &[u8], keys: &[i32]) -> Vec<u8> {
    let at = prologue.len();
    let mut switch = vec![LOOKUPSWITCH];
    while !(at + switch.len()).is_multiple_of(4) {
        switch.push(0);
    }
    let base = at + switch.len() + 8 + keys.len() * 8;
    switch.extend(s4((base - at) as i32));
    switch.extend(s4(keys.len() as i32));
    for (index, key) in keys.iter().enumerate() {
        switch.extend(s4(*key));
        switch.extend(s4((base + 2 + 3 * index - at) as i32));
    }
    let mut body = prologue.to_vec();
    body.extend(switch);
    body.extend([ICONST_0, IRETURN]);
    body.extend([BIPUSH, 10, IRETURN]);
    body.extend([BIPUSH, 11, IRETURN]);
    body.extend([BIPUSH, 12, IRETURN]);
    body
}

fn table_switch_class(extra_nops: usize) -> Vec<u8> {
    let body = table_switch_body(&[ILOAD_0], extra_nops);
    let a = ClassAssembler::new("com/example/TableSwitch");
    a.finish(&[MethodSpec::static_method("pick", "(I)I", 2, 1, body)])
}

fn lookup_switch_class(keys: &[i32]) -> Vec<u8> {
    let body = lookup_switch_body(&[ILOAD_0], keys);
    let a = ClassAssembler::new("com/example/LookupSwitch");
    a.finish(&[MethodSpec::static_method("pick", "(I)I", 2, 1, body)])
}

/// Section ids and payload lengths of one emitted module.
fn wasm_sections(bytes: &[u8]) -> Vec<(u8, usize)> {
    assert_eq!(&bytes[0..4], b"\0asm", "wasm magic");
    assert_eq!(&bytes[4..8], &[1, 0, 0, 0], "wasm version");
    let mut pos = 8usize;
    let mut sections = Vec::new();
    while pos < bytes.len() {
        let id = bytes[pos];
        pos += 1;
        let (length, next) = read_u32_leb(bytes, pos);
        pos = next;
        let end = pos + length as usize;
        assert!(end <= bytes.len(), "section {id} runs past the module");
        sections.push((id, length as usize));
        pos = end;
    }
    sections
}

fn read_u32_leb(bytes: &[u8], mut pos: usize) -> (u32, usize) {
    let mut result = 0u32;
    let mut shift = 0u32;
    loop {
        let byte = bytes[pos];
        pos += 1;
        result |= u32::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            break;
        }
        shift += 7;
        assert!(shift <= 28, "LEB128 runs past u32");
    }
    (result, pos)
}

fn emit(bytes: &[u8], name: &str, descriptor: &str) -> EmittedWasmModule {
    let class = parse(bytes);
    let method = verify_wide_method(&class, name, descriptor).expect("method verifies");
    emit_wasm_from_verified(
        &method,
        &WasmEmitOptions {
            export_name: "megu_on_tick".to_string(),
            emit_abi_version_export: true,
            import_module: "megu_v1".to_string(),
            ..WasmEmitOptions::default()
        },
    )
    .expect("method lowers")
}

fn assert_valid_section_layout(module: &EmittedWasmModule) {
    let sections = wasm_sections(&module.wasm_bytes);
    assert!(!sections.is_empty(), "no sections");
    let ids: Vec<u8> = sections.iter().map(|(id, _)| *id).collect();
    for pair in ids.windows(2) {
        assert!(pair[0] < pair[1], "section ids must ascend: {ids:?}");
    }
    for id in &ids {
        assert!(
            matches!(*id, 1 | 2 | 3 | 5 | 7 | 10),
            "unexpected section id {id}"
        );
    }
    assert_eq!(ids.last(), Some(&10), "code section must be last");
    assert!(ids.contains(&1) && ids.contains(&3) && ids.contains(&7));
}

/// A `(J)I` method computing `(tick + 5) as i32`.
fn tick_plus_five_class() -> Vec<u8> {
    let mut a = ClassAssembler::new("com/example/Tick");
    let five = a.cp.long(5);
    let body = code(&[&bc(LLOAD_0), &ldc2(five), &bc(LADD), &bc(L2I), &bc(IRETURN)]);
    a.finish(&[MethodSpec::static_method("onTick", "(J)I", 4, 2, body)])
}

fn stub_host() -> Box<dyn megu_wasm_mod_runtime::MeguHost> {
    struct StubHost;
    impl megu_wasm_mod_runtime::MeguHost for StubHost {
        fn log(&mut self, _msg: &str) {}
        fn get_block(&mut self, _x: i32, _y: i32, _z: i32) -> i32 {
            0
        }
        fn set_block(&mut self, _x: i32, _y: i32, _z: i32, _state: i32) -> i32 {
            0
        }
        fn emit_chat(&mut self, _player: i32, _msg: &str) -> i32 {
            0
        }
    }
    Box::new(StubHost)
}

fn load_into_runtime(module: &EmittedWasmModule) -> megu_wasm_mod_runtime::WasmMod {
    megu_wasm_mod_runtime::WasmMod::from_wasm(
        &module.wasm_bytes,
        stub_host(),
        megu_wasm_mod_runtime::CapabilitySet::default(),
        megu_wasm_mod_runtime::ModConfig::default(),
    )
    .expect("emitted module must load in the megu runtime")
}

/// Records the rev-3 event/entity traffic a guest produces, so a lowering
/// test can assert the exact contract calls instead of only the result.
#[derive(Clone, Default)]
struct Rev3RecordingHost {
    calls: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    cancelled: std::rc::Rc<std::cell::RefCell<Vec<i32>>>,
    damage: std::rc::Rc<std::cell::RefCell<f32>>,
    health: std::rc::Rc<std::cell::RefCell<f32>>,
}

impl megu_wasm_mod_runtime::MeguHost for Rev3RecordingHost {
    fn log(&mut self, _msg: &str) {}
    fn get_block(&mut self, _x: i32, _y: i32, _z: i32) -> i32 {
        0
    }
    fn set_block(&mut self, _x: i32, _y: i32, _z: i32, _state: i32) -> i32 {
        0
    }
    fn emit_chat(&mut self, _player: i32, _msg: &str) -> i32 {
        0
    }
    fn event_get_i32(&mut self, ctx: i32, field_id: i32) -> i32 {
        self.calls
            .borrow_mut()
            .push(format!("event_get_i32({ctx},{field_id})"));
        if field_id == REV3_EVENT_FIELD_CANCELLED
            && self.cancelled.borrow().contains(&ctx)
        {
            1
        } else {
            0
        }
    }
    fn event_set_i32(&mut self, ctx: i32, field_id: i32, value: i32) -> i32 {
        self.calls
            .borrow_mut()
            .push(format!("event_set_i32({ctx},{field_id},{value})"));
        if field_id != REV3_EVENT_FIELD_CANCELLED {
            return -1;
        }
        let mut cancelled = self.cancelled.borrow_mut();
        if value != 0 {
            if !cancelled.contains(&ctx) {
                cancelled.push(ctx);
            }
        } else {
            cancelled.retain(|existing| *existing != ctx);
        }
        0
    }
    fn event_get_f32(&mut self, ctx: i32, field_id: i32) -> f32 {
        self.calls
            .borrow_mut()
            .push(format!("event_get_f32({ctx},{field_id})"));
        if field_id == REV3_EVENT_FIELD_DAMAGE {
            *self.damage.borrow()
        } else {
            0.0
        }
    }
    fn event_set_f32(&mut self, ctx: i32, field_id: i32, value: f32) -> i32 {
        self.calls
            .borrow_mut()
            .push(format!("event_set_f32({ctx},{field_id},{value})"));
        if field_id != REV3_EVENT_FIELD_DAMAGE {
            return -1;
        }
        *self.damage.borrow_mut() = value;
        0
    }
    fn event_cancel(&mut self, ctx: i32) -> i32 {
        self.calls.borrow_mut().push(format!("event_cancel({ctx})"));
        let mut cancelled = self.cancelled.borrow_mut();
        if !cancelled.contains(&ctx) {
            cancelled.push(ctx);
        }
        0
    }
    fn entity_get_health(&mut self, entity_handle: i32) -> f32 {
        self.calls
            .borrow_mut()
            .push(format!("entity_get_health({entity_handle})"));
        *self.health.borrow()
    }
    fn entity_set_health(&mut self, entity_handle: i32, health: f32) -> i32 {
        self.calls
            .borrow_mut()
            .push(format!("entity_set_health({entity_handle},{health})"));
        *self.health.borrow_mut() = health;
        0
    }
    fn entity_hurt(&mut self, entity_handle: i32, amount: f32) -> i32 {
        self.calls
            .borrow_mut()
            .push(format!("entity_hurt({entity_handle},{amount})"));
        0
    }
}

fn rev3_guest(
    module: &EmittedWasmModule,
    host: Rev3RecordingHost,
) -> megu_wasm_mod_runtime::WasmMod {
    megu_wasm_mod_runtime::WasmMod::from_wasm(
        &module.wasm_bytes,
        Box::new(host),
        megu_wasm_mod_runtime::CapabilitySet::NONE
            .granted(megu_wasm_mod_runtime::Capability::EntityEvents),
        megu_wasm_mod_runtime::ModConfig::default(),
    )
    .expect("a rev-3 module must load in the megu runtime")
}

fn absorb_surface_shape_error() -> bool {
    let mut surface = ShimSurface::default();
    absorb_surface_json(&mut surface, "{\"classes\": {\"a/B\": {\"methods\": [1]}}}").is_err()
}

struct TypedHost {
    classes: BTreeMap<u32, String>,
}

impl SubsetVmHost for TypedHost {
    fn call(&mut self, _kind: HostCallKind, _args: &[VmValue]) -> Result<Option<VmValue>, VmError> {
        Err(VmError::HostError("unused".into()))
    }
}

impl WideSubsetVmHost for TypedHost {
    fn call_wide(
        &mut self,
        _kind: ModHostCall,
        _args: &[WideValue],
    ) -> Result<Option<WideValue>, VmError> {
        Err(VmError::HostError("unused".into()))
    }

    fn ref_class(&self, handle: u32) -> Option<&str> {
        self.classes.get(&handle).map(String::as_str)
    }
}

#[allow(clippy::too_many_arguments)]
fn build_indy_class(
    this_name: &str,
    bsm_owner: &str,
    bsm_name: &str,
    bsm_desc: &str,
    bsm_args: &[(&str, u8)], // ("str", 8) or ("mtype", 16) or ("mref_static", 6)
    indy_name: &str,
    indy_desc: &str,
    method_desc: &str,
    body: &[u8],
    extra_method: Option<(&str, &str, u16, u16, &[u8])>,
) -> Vec<u8> {
    let mut entries: Vec<Vec<u8>> = Vec::new();
    let utf8 = |entries: &mut Vec<Vec<u8>>, s: &str| -> u16 {
        let mut e = vec![1u8];
        e.extend_from_slice(&(s.len() as u16).to_be_bytes());
        e.extend_from_slice(s.as_bytes());
        entries.push(e);
        entries.len() as u16
    };
    let cls = |entries: &mut Vec<Vec<u8>>, s: &str| -> u16 {
        let u = utf8(entries, s);
        let mut e = vec![7u8];
        e.extend_from_slice(&u.to_be_bytes());
        entries.push(e);
        entries.len() as u16
    };
    let nat = |entries: &mut Vec<Vec<u8>>, n: &str, d: &str| -> u16 {
        let nu = utf8(entries, n);
        let du = utf8(entries, d);
        let mut e = vec![12u8];
        e.extend_from_slice(&nu.to_be_bytes());
        e.extend_from_slice(&du.to_be_bytes());
        entries.push(e);
        entries.len() as u16
    };
    let mref = |entries: &mut Vec<Vec<u8>>, tag: u8, o: &str, n: &str, d: &str| -> u16 {
        let c = cls(entries, o);
        let nt = nat(entries, n, d);
        let mut e = vec![tag];
        e.extend_from_slice(&c.to_be_bytes());
        e.extend_from_slice(&nt.to_be_bytes());
        entries.push(e);
        entries.len() as u16
    };

    let this_idx = cls(&mut entries, this_name);
    let super_idx = cls(&mut entries, "java/lang/Object");
    let code_idx = utf8(&mut entries, "Code");
    let bsm_attr_idx = utf8(&mut entries, "BootstrapMethods");

    let bsm_mr = mref(&mut entries, 10, bsm_owner, bsm_name, bsm_desc);
    let bsm_mh = {
        let mut e = vec![15u8, 6u8]; // REF_invokeStatic = 6
        e.extend_from_slice(&bsm_mr.to_be_bytes());
        entries.push(e);
        entries.len() as u16
    };

    let mut bsm_arg_idxs = Vec::new();
    for &(val, tag) in bsm_args {
        let idx = match tag {
            8 => {
                let u = utf8(&mut entries, val);
                let mut e = vec![8u8];
                e.extend_from_slice(&u.to_be_bytes());
                entries.push(e);
                entries.len() as u16
            }
            16 => {
                let u = utf8(&mut entries, val);
                let mut e = vec![16u8];
                e.extend_from_slice(&u.to_be_bytes());
                entries.push(e);
                entries.len() as u16
            }
            6 => {
                // Format: "owner#name#desc"
                let parts: Vec<&str> = val.split('#').collect();
                let mr = mref(&mut entries, 10, parts[0], parts[1], parts[2]);
                let mut e = vec![15u8, 6u8];
                e.extend_from_slice(&mr.to_be_bytes());
                entries.push(e);
                entries.len() as u16
            }
            _ => unreachable!("unsupported test bsm arg tag {tag}"),
        };
        bsm_arg_idxs.push(idx);
    }

    let indy_nat = nat(&mut entries, indy_name, indy_desc);
    let indy_cp = {
        let mut e = vec![18u8]; // CONSTANT_InvokeDynamic
        e.extend_from_slice(&0u16.to_be_bytes()); // bsm index 0
        e.extend_from_slice(&indy_nat.to_be_bytes());
        entries.push(e);
        entries.len() as u16
    };
    let sam_ifref = if extra_method.is_some() {
        Some(mref(
            &mut entries,
            11,
            "java/util/function/IntUnaryOperator",
            "applyAsInt",
            "(I)I",
        ))
    } else {
        None
    };

    let run_name = utf8(&mut entries, "run");
    let run_desc = utf8(&mut entries, method_desc);
    let extra_meta = extra_method.map(|(en, ed, ms, ml, ec)| {
        (utf8(&mut entries, en), utf8(&mut entries, ed), ms, ml, ec)
    });

    // Patch placeholder 0xFF, 0xFE for indy_cp and 0xFF, 0xFD for sam_ifref
    let mut patched = body.to_vec();
    let mut i = 0;
    while i + 1 < patched.len() {
        if patched[i] == 0xFF && patched[i + 1] == 0xFE {
            let b = indy_cp.to_be_bytes();
            patched[i] = b[0];
            patched[i + 1] = b[1];
            i += 2;
        } else if patched[i] == 0xFF && patched[i + 1] == 0xFD {
            let b = sam_ifref.expect("sam").to_be_bytes();
            patched[i] = b[0];
            patched[i + 1] = b[1];
            i += 2;
        } else {
            i += 1;
        }
    }

    let encode_code_attr = |max_stack: u16, max_locals: u16, code_bytes: &[u8]| -> Vec<u8> {
        let mut body_out = Vec::new();
        body_out.extend_from_slice(&max_stack.to_be_bytes());
        body_out.extend_from_slice(&max_locals.to_be_bytes());
        body_out.extend_from_slice(&(code_bytes.len() as u32).to_be_bytes());
        body_out.extend_from_slice(code_bytes);
        body_out.extend_from_slice(&0u16.to_be_bytes());
        body_out.extend_from_slice(&0u16.to_be_bytes());
        let mut attr = Vec::new();
        attr.extend_from_slice(&code_idx.to_be_bytes());
        attr.extend_from_slice(&(body_out.len() as u32).to_be_bytes());
        attr.extend_from_slice(&body_out);
        attr
    };

    let mut out = Vec::new();
    out.extend_from_slice(&0xCAFE_BABEu32.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&65u16.to_be_bytes());
    out.extend_from_slice(&((entries.len() + 1) as u16).to_be_bytes());
    for e in &entries {
        out.extend_from_slice(e);
    }
    out.extend_from_slice(&0x0021u16.to_be_bytes());
    out.extend_from_slice(&this_idx.to_be_bytes());
    out.extend_from_slice(&super_idx.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    let mcount: u16 = if extra_meta.is_some() { 2 } else { 1 };
    out.extend_from_slice(&mcount.to_be_bytes());
    // Method: run
    out.extend_from_slice(&0x0009u16.to_be_bytes());
    out.extend_from_slice(&run_name.to_be_bytes());
    out.extend_from_slice(&run_desc.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&encode_code_attr(4, 4, &patched));
    if let Some((en, ed, ms, ml, ec)) = extra_meta {
        out.extend_from_slice(&0x000Au16.to_be_bytes()); // private static
        out.extend_from_slice(&en.to_be_bytes());
        out.extend_from_slice(&ed.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&encode_code_attr(ms, ml, ec));
    }
    // Class attribute: BootstrapMethods
    out.extend_from_slice(&1u16.to_be_bytes());
    let mut bsm_body = Vec::new();
    bsm_body.extend_from_slice(&1u16.to_be_bytes()); // num_bootstrap_methods
    bsm_body.extend_from_slice(&bsm_mh.to_be_bytes());
    bsm_body.extend_from_slice(&(bsm_arg_idxs.len() as u16).to_be_bytes());
    for aidx in bsm_arg_idxs {
        bsm_body.extend_from_slice(&aidx.to_be_bytes());
    }
    out.extend_from_slice(&bsm_attr_idx.to_be_bytes());
    out.extend_from_slice(&(bsm_body.len() as u32).to_be_bytes());
    out.extend_from_slice(&bsm_body);
    out
}

mod arith;
mod fields_hosts;
mod wasm;
mod opcode_table;
mod dup_arena;
mod surface;
mod objects;
mod intrinsics;
mod waves;
mod step_b;
