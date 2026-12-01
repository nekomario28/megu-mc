// SPDX-License-Identifier: LGPL-3.0-or-later

//! End-to-end Tier-2 tests: a real JVMS §4 `.class` goes through the static bus
//! lifter, the widened verifier, the WebAssembly lowering, the `MWC1` AOT cache
//! and finally `megu-wasm-mod-runtime`'s `PluginSupervisor` — with **no JVM
//! anywhere in the path**.
//!
//! The fixtures are hand-assembled class files (no `javac`, no JVM, no external
//! crates), mirroring `seedprotect-1.0.0.jar`:
//!
//! ```text
//! @Mod("seedprotect")
//! public final class SeedProtectMod {
//!     public SeedProtectMod() { NeoForge.EVENT_BUS.register(this); }
//!     @SubscribeEvent
//!     public void onFarmlandTrample(BlockEvent.FarmlandTrampleEvent event) {
//!         event.setCanceled(true);
//!     }
//!     // The Megu-native entry a Tier-2 port declares (see the report):
//!     public static int megu_on_event(int hookId, int ctx) { ... }
//! }
//! ```
//!
//! Two upstream seams are pinned here because they decide what is reachable
//! today; both are recorded as debt rather than compensated for downstream:
//!
//! 1. `emit_wasm_from_verified` derives the export signature from the JVM
//!    descriptor, so a lifted `(L<event>;)V` handler lowers to `(i32) -> ()`
//!    and cannot be `megu_on_event(i32, i32) -> i32`. The pipeline therefore
//!    escalates that handler explicitly
//!    (`Tier3EscalationReason::AbiEntryShapeUnsupported`).
//! 2. The VM's event-call imports (`host_event_cancel`, `host_event_set_canceled`)
//!    do not match the rev-3 ABI bindings (`host_event_cancel(i32) -> i32`,
//!    `host_event_set_i32(ctx, field, value) -> i32`). The one VM host call
//!    whose name *and* signature do match the runtime table is
//!    `host_entity_hurt(i32, f32) -> i32`, which is what the dispatch test
//!    drives so the host-observation assertion is real rather than asserted on
//!    a module the runtime would reject at load.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use mod_adapter_core::bytecode_subset_vm::{parse_class_methods, verify_wide_method, VmError};
use mod_adapter_core::tier2_arena_cache::{
    ArenaBudget, ArenaError, ArenaValue, WasmAotCache, WasmAotCacheKey,
};
use mod_adapter_core::tier2_wasm_pipeline::{
    Tier2CompileReport, Tier2CompileRequest, Tier2Diagnostic, Tier2HookRuntimeBridge,
    Tier2ModCompiler, Tier3EscalationReason, MEGU_ON_EVENT_ENTRY, MEGU_V1_ENTRIES, TIER2_ABI_REV,
};
use megu_wasm_mod_runtime::{
    Capability, CapabilitySet, MeguHost, ModConfig, PluginConfig, PluginKvLimits,
    PluginSupervisor, WasmMod, EVENT_HOOK_CONTRACT_REV, EVENT_RESULT_ALLOW, EVENT_RESULT_CANCEL,
    EXPORT_ON_BLOCK_INTERACT, EXPORT_ON_EVENT, EXPORT_ON_LOAD, EXPORT_ON_TICK,
};

// ---------------------------------------------------------------------------
// JVMS §6 opcodes used by the fixtures
// ---------------------------------------------------------------------------

const ALOAD_0: u8 = 0x2A;
const ALOAD_1: u8 = 0x2B;
const ICONST_0: u8 = 0x03;
const ICONST_1: u8 = 0x04;
const FCONST_2: u8 = 0x0D;
const POP: u8 = 0x57;
const RETURN: u8 = 0xB1;
const IRETURN: u8 = 0xAC;

fn invokespecial(index: u16) -> Vec<u8> {
    let [hi, lo] = index.to_be_bytes();
    vec![0xB7, hi, lo]
}

fn invokestatic(index: u16) -> Vec<u8> {
    let [hi, lo] = index.to_be_bytes();
    vec![0xB8, hi, lo]
}

fn invokevirtual(index: u16) -> Vec<u8> {
    let [hi, lo] = index.to_be_bytes();
    vec![0xB6, hi, lo]
}

fn invokeinterface(index: u16, count: u8) -> Vec<u8> {
    let [hi, lo] = index.to_be_bytes();
    vec![0xB9, hi, lo, count, 0]
}

fn getstatic(index: u16) -> Vec<u8> {
    let [hi, lo] = index.to_be_bytes();
    vec![0xB2, hi, lo]
}

// ---------------------------------------------------------------------------
// Class-file fixture builder (constant pool + annotations + Code)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Pool {
    entries: Vec<Vec<u8>>,
    utf8_index: BTreeMap<String, u16>,
    class_index: BTreeMap<String, u16>,
    name_and_type_index: BTreeMap<(String, String), u16>,
    member_index: BTreeMap<(u8, String, String, String), u16>,
}

impl Pool {
    fn push(&mut self, entry: Vec<u8>) -> u16 {
        self.entries.push(entry);
        self.entries.len() as u16
    }

    fn utf8(&mut self, text: &str) -> u16 {
        if let Some(&index) = self.utf8_index.get(text) {
            return index;
        }
        let mut entry = vec![1u8];
        entry.extend_from_slice(&(text.len() as u16).to_be_bytes());
        entry.extend_from_slice(text.as_bytes());
        let index = self.push(entry);
        self.utf8_index.insert(text.to_string(), index);
        index
    }

    fn class(&mut self, internal: &str) -> u16 {
        if let Some(&index) = self.class_index.get(internal) {
            return index;
        }
        let name_index = self.utf8(internal);
        let mut entry = vec![7u8];
        entry.extend_from_slice(&name_index.to_be_bytes());
        let index = self.push(entry);
        self.class_index.insert(internal.to_string(), index);
        index
    }

    fn name_and_type(&mut self, name: &str, descriptor: &str) -> u16 {
        let key = (name.to_string(), descriptor.to_string());
        if let Some(&index) = self.name_and_type_index.get(&key) {
            return index;
        }
        let name_index = self.utf8(name);
        let descriptor_index = self.utf8(descriptor);
        let mut entry = vec![12u8];
        entry.extend_from_slice(&name_index.to_be_bytes());
        entry.extend_from_slice(&descriptor_index.to_be_bytes());
        let index = self.push(entry);
        self.name_and_type_index.insert(key, index);
        index
    }

    /// `CONSTANT_Fieldref` (9), `Methodref` (10) or `InterfaceMethodref` (11).
    fn member(&mut self, tag: u8, owner: &str, name: &str, descriptor: &str) -> u16 {
        let key = (
            tag,
            owner.to_string(),
            name.to_string(),
            descriptor.to_string(),
        );
        if let Some(&index) = self.member_index.get(&key) {
            return index;
        }
        let class_index = self.class(owner);
        let name_and_type = self.name_and_type(name, descriptor);
        let mut entry = vec![tag];
        entry.extend_from_slice(&class_index.to_be_bytes());
        entry.extend_from_slice(&name_and_type.to_be_bytes());
        let index = self.push(entry);
        self.member_index.insert(key, index);
        index
    }
}

struct FixtureMethod {
    access: u16,
    name: String,
    descriptor: String,
    annotations: Vec<Vec<u8>>,
    code: Option<Vec<u8>>,
    max_stack: u16,
    max_locals: u16,
}

struct ClassFixture {
    pool: Pool,
    this_name: String,
    super_name: String,
    class_annotations: Vec<Vec<u8>>,
    methods: Vec<FixtureMethod>,
}

impl ClassFixture {
    fn new(this_name: &str) -> Self {
        Self {
            pool: Pool::default(),
            this_name: this_name.to_string(),
            super_name: "java/lang/Object".to_string(),
            class_annotations: Vec::new(),
            methods: Vec::new(),
        }
    }

    /// One encoded annotation: `type_desc` plus `(element name, encoded value)`
    /// pairs.
    fn annotation(&mut self, type_desc: &str, elements: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let type_index = self.pool.utf8(type_desc);
        let mut out = Vec::new();
        out.extend_from_slice(&type_index.to_be_bytes());
        out.extend_from_slice(&(elements.len() as u16).to_be_bytes());
        for (name, value) in elements {
            let name_index = self.pool.utf8(name);
            out.extend_from_slice(&name_index.to_be_bytes());
            out.extend_from_slice(value);
        }
        out
    }

    fn add_method(&mut self, method: FixtureMethod) {
        self.methods.push(method);
    }

    fn bytes(&mut self) -> Vec<u8> {
        let this_name = self.this_name.clone();
        let super_name = self.super_name.clone();
        let this_index = self.pool.class(&this_name);
        let super_index = self.pool.class(&super_name);
        let code_attr = self.pool.utf8("Code");
        let annotations_attr = self.pool.utf8("RuntimeVisibleAnnotations");

        // Resolve every name/descriptor index before the pool is serialized.
        let methods = std::mem::take(&mut self.methods);
        let mut resolved = Vec::with_capacity(methods.len());
        for method in &methods {
            let name_index = self.pool.utf8(&method.name);
            let descriptor_index = self.pool.utf8(&method.descriptor);
            resolved.push((name_index, descriptor_index));
        }

        let mut out = Vec::new();
        out.extend_from_slice(&[0xCA, 0xFE, 0xBA, 0xBE]);
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&61u16.to_be_bytes());
        out.extend_from_slice(&((self.pool.entries.len() + 1) as u16).to_be_bytes());
        for entry in &self.pool.entries {
            out.extend_from_slice(entry);
        }
        out.extend_from_slice(&0x0021u16.to_be_bytes());
        out.extend_from_slice(&this_index.to_be_bytes());
        out.extend_from_slice(&super_index.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes()); // interfaces
        out.extend_from_slice(&0u16.to_be_bytes()); // fields
        out.extend_from_slice(&(methods.len() as u16).to_be_bytes());
        for (method, (name_index, descriptor_index)) in methods.iter().zip(&resolved) {
            out.extend_from_slice(&method.access.to_be_bytes());
            out.extend_from_slice(&name_index.to_be_bytes());
            out.extend_from_slice(&descriptor_index.to_be_bytes());
            let mut attributes = 0u16;
            if !method.annotations.is_empty() {
                attributes += 1;
            }
            if method.code.is_some() {
                attributes += 1;
            }
            out.extend_from_slice(&attributes.to_be_bytes());
            if !method.annotations.is_empty() {
                let mut body = Vec::new();
                body.extend_from_slice(&(method.annotations.len() as u16).to_be_bytes());
                for annotation in &method.annotations {
                    body.extend_from_slice(annotation);
                }
                out.extend_from_slice(&annotations_attr.to_be_bytes());
                out.extend_from_slice(&(body.len() as u32).to_be_bytes());
                out.extend_from_slice(&body);
            }
            if let Some(code) = &method.code {
                let mut body = Vec::new();
                body.extend_from_slice(&method.max_stack.to_be_bytes());
                body.extend_from_slice(&method.max_locals.to_be_bytes());
                body.extend_from_slice(&(code.len() as u32).to_be_bytes());
                body.extend_from_slice(code);
                body.extend_from_slice(&0u16.to_be_bytes());
                body.extend_from_slice(&0u16.to_be_bytes());
                out.extend_from_slice(&code_attr.to_be_bytes());
                out.extend_from_slice(&(body.len() as u32).to_be_bytes());
                out.extend_from_slice(&body);
            }
        }
        self.methods = methods;

        let class_annotations = std::mem::take(&mut self.class_annotations);
        if class_annotations.is_empty() {
            out.extend_from_slice(&0u16.to_be_bytes());
        } else {
            let mut body = Vec::new();
            body.extend_from_slice(&(class_annotations.len() as u16).to_be_bytes());
            for annotation in &class_annotations {
                body.extend_from_slice(annotation);
            }
            out.extend_from_slice(&1u16.to_be_bytes());
            out.extend_from_slice(&annotations_attr.to_be_bytes());
            out.extend_from_slice(&(body.len() as u32).to_be_bytes());
            out.extend_from_slice(&body);
        }
        self.class_annotations = class_annotations;
        out
    }
}

fn string_element(pool: &mut Pool, value: &str) -> Vec<u8> {
    let index = pool.utf8(value);
    let mut out = vec![b's'];
    out.extend_from_slice(&index.to_be_bytes());
    out
}

const MOD_ANNOTATION: &str = "Lnet/neoforged/fml/common/Mod;";
const SUBSCRIBE_EVENT_ANNOTATION: &str = "Lnet/neoforged/bus/api/SubscribeEvent;";
const NEOFORGE_OWNER: &str = "net/neoforged/neoforge/common/NeoForge";
const EVENT_BUS_OWNER: &str = "net/neoforged/bus/api/IEventBus";
const EVENT_BUS_DESC: &str = "Lnet/neoforged/bus/api/IEventBus;";
const TRAMPLE_DESC: &str =
    "(Lnet/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent;)V";
const TRAMPLE_EVENT: &str = "net/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent";
/// The Megu-native event entry: hook id + the host's opaque `ctx` handle.
const MEGU_ON_EVENT_DESC: &str = "(ILnet/minecraft/world/entity/Entity;)I";

/// `super(); NeoForge.EVENT_BUS.register(this);` — the two-line `@Mod`
/// constructor every NeoForge mod class carries.
fn bus_registering_constructor(fixture: &mut ClassFixture) -> Vec<u8> {
    let super_init = fixture
        .pool
        .member(10, "java/lang/Object", "<init>", "()V");
    let event_bus = fixture
        .pool
        .member(9, NEOFORGE_OWNER, "EVENT_BUS", EVENT_BUS_DESC);
    let register = fixture.pool.member(
        11,
        EVENT_BUS_OWNER,
        "register",
        "(Ljava/lang/Object;)Lnet/neoforged/bus/api/IEventBus;",
    );
    let mut code = vec![ALOAD_0];
    code.extend_from_slice(&invokespecial(super_init));
    code.extend_from_slice(&getstatic(event_bus));
    code.push(ALOAD_0);
    code.extend_from_slice(&invokeinterface(register, 2));
    code.push(POP);
    code.push(RETURN);
    code
}

/// `event.setCanceled(true)` — the real seedprotect handler body.
fn cancel_trample_handler(fixture: &mut ClassFixture) -> Vec<u8> {
    let set_canceled =
        fixture
            .pool
            .member(10, TRAMPLE_EVENT, "setCanceled", "(Z)V");
    let mut code = vec![ALOAD_1, ICONST_1];
    code.extend_from_slice(&invokevirtual(set_canceled));
    code.push(RETURN);
    code
}

/// The Megu-native entry: `megu_on_event(hookId, ctx)` applies 2.0 damage to
/// the handle the host passed as `ctx`.
///
/// The ABI's `ctx` is an opaque `i32` handle; the faithful JVM spelling of that
/// parameter is a reference, so the entry's descriptor is
/// `(ILnet/minecraft/world/entity/Entity;)I`, which lowers to exactly
/// `megu_on_event(i32, i32) -> i32` (`WasmKind::of(Ref) == I32`). `aload_1` is
/// the `ctx` handle, which is exactly what `host_entity_hurt(ctx, amount)`
/// consumes.
fn megu_on_event_entry(fixture: &mut ClassFixture) -> Vec<u8> {
    let hurt = fixture.pool.member(
        10,
        "net/minecraft/world/entity/Entity",
        "hurt",
        "(F)Z",
    );
    let mut code = vec![ALOAD_1, FCONST_2];
    code.extend_from_slice(&invokevirtual(hurt));
    code.push(POP);
    code.push(ICONST_0); // EVENT_RESULT_ALLOW; the host applies the mutation
    code.push(IRETURN);
    code
}

/// The seedprotect-shaped class: `@Mod` entrypoint, real `@SubscribeEvent`
/// trample handler, plus the declared `megu_on_event` ABI entry.
fn seedprotect_class() -> Vec<u8> {
    let mut fixture = ClassFixture::new("com/seedprotect/SeedProtectMod");
    let mod_value = string_element(&mut fixture.pool, "seedprotect");
    let mod_annotation = fixture.annotation(MOD_ANNOTATION, &[("value", mod_value)]);
    fixture.class_annotations.push(mod_annotation);

    let constructor = bus_registering_constructor(&mut fixture);
    fixture.add_method(FixtureMethod {
        access: 0x0001,
        name: "<init>".to_string(),
        descriptor: "()V".to_string(),
        annotations: Vec::new(),
        code: Some(constructor),
        max_stack: 2,
        max_locals: 1,
    });

    let subscribe = fixture.annotation(SUBSCRIBE_EVENT_ANNOTATION, &[]);
    let handler = cancel_trample_handler(&mut fixture);
    fixture.add_method(FixtureMethod {
        access: 0x0001,
        name: "onFarmlandTrample".to_string(),
        descriptor: TRAMPLE_DESC.to_string(),
        annotations: vec![subscribe],
        code: Some(handler),
        max_stack: 2,
        max_locals: 2,
    });

    let entry = megu_on_event_entry(&mut fixture);
    fixture.add_method(FixtureMethod {
        access: 0x0009,
        name: "megu_on_event".to_string(),
        descriptor: MEGU_ON_EVENT_DESC.to_string(),
        annotations: Vec::new(),
        code: Some(entry),
        max_stack: 2,
        max_locals: 2,
    });
    fixture.bytes()
}

/// A class whose `@Mod` constructor calls `Runtime.getRuntime()`: exactly the
/// shape the static scanner refuses to lift.
fn reflective_class() -> Vec<u8> {
    let mut fixture = ClassFixture::new("com/example/ReflectiveMod");
    let mod_annotation = fixture.annotation(MOD_ANNOTATION, &[]);
    fixture.class_annotations.push(mod_annotation);

    let super_init = fixture
        .pool
        .member(10, "java/lang/Object", "<init>", "()V");
    let runtime = fixture.pool.member(
        10,
        "java/lang/Runtime",
        "getRuntime",
        "()Ljava/lang/Runtime;",
    );
    let mut constructor = vec![ALOAD_0];
    constructor.extend_from_slice(&invokespecial(super_init));
    constructor.extend_from_slice(&invokestatic(runtime));
    constructor.push(POP);
    constructor.push(RETURN);
    fixture.add_method(FixtureMethod {
        access: 0x0001,
        name: "<init>".to_string(),
        descriptor: "()V".to_string(),
        annotations: Vec::new(),
        code: Some(constructor),
        max_stack: 2,
        max_locals: 1,
    });

    let subscribe = fixture.annotation(SUBSCRIBE_EVENT_ANNOTATION, &[]);
    fixture.add_method(FixtureMethod {
        access: 0x0001,
        name: "onFarmlandTrample".to_string(),
        descriptor: TRAMPLE_DESC.to_string(),
        annotations: vec![subscribe],
        code: Some(vec![RETURN]),
        max_stack: 0,
        max_locals: 2,
    });
    fixture.bytes()
}

// ---------------------------------------------------------------------------
// Host + temp-dir helpers
// ---------------------------------------------------------------------------

/// Records every `host_entity_hurt` the guest issues.
#[derive(Default)]
struct RecordingHost {
    hurts: Vec<(i32, f32)>,
    logs: Vec<String>,
}

impl MeguHost for RecordingHost {
    fn log(&mut self, msg: &str) {
        self.logs.push(msg.to_string());
    }

    fn get_block(&mut self, _x: i32, _y: i32, _z: i32) -> i32 {
        0
    }

    fn set_block(&mut self, _x: i32, _y: i32, _z: i32, _state: i32) -> i32 {
        0
    }

    fn emit_chat(&mut self, _player: i32, _msg: &str) -> i32 {
        0
    }

    fn entity_hurt(&mut self, entity_handle: i32, amount: f32) -> i32 {
        self.hurts.push((entity_handle, amount));
        0
    }
}

fn plugin_config() -> PluginConfig {
    PluginConfig {
        runtime: ModConfig::default(),
        capabilities: CapabilitySet::NONE.granted(Capability::EntityEvents),
        max_contract_rev: EVENT_HOOK_CONTRACT_REV,
    }
}

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let unique = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "megu-tier2-{}-{unique}-{label}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

/// Every `*.mwc1` entry currently in `dir`.
fn cache_entries(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("read cache dir")
        .map(|entry| entry.expect("dir entry").path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("mwc1"))
        .collect();
    found.sort();
    found
}

fn compile(compiler: &Tier2ModCompiler, class_bytes: &[u8]) -> Tier2CompileReport {
    compiler
        .compile(&Tier2CompileRequest {
            class_bytes,
            jar_sha256: [0x5A; 32],
        })
        .expect("compile")
}

// ---------------------------------------------------------------------------
// 1. seedprotect-shaped mod, zero JVM
// ---------------------------------------------------------------------------

#[test]
fn seedprotect_shaped_mod_runs_zero_jvm_end_to_end() {
    let dir = temp_dir("seedprotect");
    let cache = WasmAotCache::open(&dir, 1024 * 1024).expect("open cache");
    let compiler = Tier2ModCompiler::new(cache);
    let bytes = seedprotect_class();

    // -- Run 1: cold cache, verify + lower + store -------------------------
    let first = compile(&compiler, &bytes);
    assert_eq!(first.class_name, "com.seedprotect.SeedProtectMod");
    assert!(first.diagnostics.is_empty(), "cold cache is not a diagnostic");
    let hooks = first.hooks();
    assert_eq!(hooks.len(), 1, "only the declared ABI entry is dispatchable");
    let hook = &hooks[0];
    assert_eq!(hook.method_name, "megu_on_event");
    assert_eq!(hook.export_name, EXPORT_ON_EVENT);
    assert!(!hook.cache_hit, "run 1 must miss");
    assert_eq!(hook.required_imports, vec!["host_entity_hurt".to_string()]);
    assert!(hook.wasm_bytes.starts_with(b"\0asm\x01\0\0\0"));

    // The lifted NeoForge handler is escalated with both exact shapes — the
    // lowering derives the export signature from the descriptor, so a
    // `(L<event>;)V` handler cannot serve `megu_on_event`.
    let shape = first
        .escalations()
        .iter()
        .find_map(|reason| match reason {
            Tier3EscalationReason::AbiEntryShapeUnsupported {
                method_name,
                required_export,
                required_shape,
                lowered_shape,
                ..
            } => Some((
                method_name.clone(),
                *required_export,
                required_shape.clone(),
                lowered_shape.clone(),
            )),
            _ => None,
        })
        .expect("the lifted handler escalates with its exact shapes");
    assert_eq!(shape.0, "onFarmlandTrample");
    assert_eq!(shape.1, EXPORT_ON_EVENT);
    assert_eq!(shape.2, "(i32, i32) -> i32");
    assert_eq!(shape.3, "(i32) -> ()");
    assert!(
        !first.is_zero_jvm_ready(),
        "the lifted handler still needs the JVM today"
    );

    // The real seedprotect body is *also* outside the VM's allowlist today:
    // `BlockEvent$FarmlandTrampleEvent` is not in the NeoForge event data, so
    // `setCanceled` resolves to `UnknownHostCall`. Recorded as debt owned by
    // `bytecode_subset_vm`'s allowlist tables, not compensated for here.
    let class = parse_class_methods(&bytes).expect("parse");
    let handler_error = verify_wide_method(&class, "onFarmlandTrample", TRAMPLE_DESC)
        .expect_err("the trample event row is missing from the VM allowlist");
    assert!(
        matches!(&handler_error, VmError::UnknownHostCall { .. }),
        "unexpected verifier verdict: {handler_error:?}"
    );

    // Exactly one MWC1 entry was written.
    let entries = cache_entries(&dir);
    assert_eq!(entries.len(), 1, "one module cached");
    let cached_bytes = std::fs::read(&entries[0]).expect("read cached entry");
    assert_eq!(&cached_bytes[..4], &b"MWC1"[..]);

    // -- Run 2: warm cache, byte-identical module, no verification ---------
    let second = compile(&compiler, &bytes);
    let warm = second.hooks();
    assert_eq!(warm.len(), 1);
    assert!(warm[0].cache_hit, "run 2 must hit");
    assert_eq!(
        warm[0].wasm_bytes, hook.wasm_bytes,
        "a cache hit serves the exact same module"
    );
    assert_eq!(warm[0].required_imports, hook.required_imports);

    // -- Load into megu-wasm-mod-runtime and dispatch, zero JVM -----------
    let mut supervisor = PluginSupervisor::new(PluginKvLimits::default());
    let mut host = RecordingHost::default();
    let receipt = supervisor
        .load_plugin("seedprotect", &hook.wasm_bytes, plugin_config(), &mut host)
        .expect("emitted module must load in the runtime");
    assert_eq!(receipt.contract_rev, EVENT_HOOK_CONTRACT_REV);
    assert!(supervisor.quarantined("seedprotect").is_none());

    let report = supervisor.dispatch_event(&mut host, 1, 7);
    assert_eq!(report.outcomes.len(), 1);
    assert_eq!(report.outcomes[0].result, Ok(EVENT_RESULT_ALLOW));
    assert!(!report.cancelled);
    // The host observed the exact mutation the guest performed, on the exact
    // context handle the host itself passed.
    assert_eq!(host.hurts, vec![(7, 2.0)]);
    assert!(host.logs.is_empty(), "the hook body logs nothing");

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 2. Corrupt cache entry recovers observably
// ---------------------------------------------------------------------------

#[test]
fn corrupt_wasm_cache_entry_recovers_observably() {
    let dir = temp_dir("corrupt");
    let cache = WasmAotCache::open(&dir, 1024 * 1024).expect("open cache");
    let compiler = Tier2ModCompiler::new(cache);
    let bytes = seedprotect_class();

    let first = compile(&compiler, &bytes);
    let good = first.hooks()[0].wasm_bytes.clone();
    let entries = cache_entries(&dir);
    assert_eq!(entries.len(), 1);

    // Flip one byte inside the payload: the MWC1 hash gate must reject it.
    let mut corrupted = std::fs::read(&entries[0]).expect("read entry");
    let last = corrupted.len() - 1;
    corrupted[last] ^= 0xFF;
    std::fs::write(&entries[0], &corrupted).expect("write corrupt entry");

    let recovered = compile(&compiler, &bytes);
    assert!(
        recovered
            .diagnostics
            .iter()
            .any(|diagnostic| matches!(diagnostic, Tier2Diagnostic::CorruptCacheEntry { .. })),
        "corruption must be observable: {:?}",
        recovered.diagnostics
    );
    assert!(
        recovered.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            Tier2Diagnostic::CorruptCacheEntryInvalidated { .. }
        )),
        "the corrupt entry must be invalidated: {:?}",
        recovered.diagnostics
    );
    let hook = &recovered.hooks()[0];
    assert!(!hook.cache_hit, "a corrupt entry is a miss, not a hit");
    assert_eq!(
        hook.wasm_bytes, good,
        "the recompile is byte-identical to the original module"
    );

    // The recovered module is installed and dispatchable.
    let entries = cache_entries(&dir);
    assert_eq!(entries.len(), 1, "the entry was replaced, not duplicated");
    let mut supervisor = PluginSupervisor::new(PluginKvLimits::default());
    let mut host = RecordingHost::default();
    supervisor
        .load_plugin("seedprotect", &hook.wasm_bytes, plugin_config(), &mut host)
        .expect("recovered module loads");
    let report = supervisor.dispatch_event(&mut host, 1, 3);
    assert_eq!(report.outcomes[0].result, Ok(EVENT_RESULT_ALLOW));
    assert_eq!(host.hurts, vec![(3, 2.0)]);

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 3. Reflective mod escalates fail-closed to Tier 3
// ---------------------------------------------------------------------------

#[test]
fn reflective_mod_escalates_fail_closed_to_tier3() {
    let dir = temp_dir("reflective");
    let cache = WasmAotCache::open(&dir, 1024 * 1024).expect("open cache");
    let compiler = Tier2ModCompiler::new(cache);
    let bytes = reflective_class();

    let report = compile(&compiler, &bytes);
    assert!(
        !report.is_zero_jvm_ready(),
        "a reflective constructor must not claim zero-JVM readiness"
    );
    assert!(report.hooks().is_empty(), "no module may be emitted");
    assert!(
        report.escalations().iter().any(|reason| matches!(
            reason,
            Tier3EscalationReason::NonTrivialConstructor { .. }
        )),
        "the constructor reason must be explicit: {:?}",
        report.escalations()
    );
    assert!(cache_entries(&dir).is_empty(), "nothing may be cached");
    assert_eq!(
        compiler.cache().total_bytes().expect("total"),
        0,
        "the AOT cache stays empty"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 4. Arena handles never cross a dispatch boundary
// ---------------------------------------------------------------------------

#[test]
fn hook_arena_resets_automatically_between_dispatches() {
    let mut bridge = Tier2HookRuntimeBridge::new(ArenaBudget::HARD);
    assert_eq!(bridge.dispatches(), 0);

    let first_handle = bridge.dispatch(|scope| {
        let handle = scope
            .alloc(ArenaValue::BlockPos { x: 4, y: 5, z: 6 })
            .expect("alloc");
        assert_eq!(scope.kind(handle).expect("kind"), "BlockPos");
        handle
    });
    assert_eq!(bridge.dispatches(), 1);
    assert_eq!(bridge.arena().object_count(), 0, "the scope reset the arena");

    // Dispatch #2 must not be able to read dispatch #1's handle.
    let error = bridge.dispatch(|scope| scope.get(first_handle).unwrap_err());
    assert_eq!(error, ArenaError::StaleHandle);
    assert_eq!(bridge.dispatches(), 2);

    // A handle minted in dispatch #2 is valid there and stale in #3.
    let second_handle = bridge.dispatch(|scope| {
        let handle = scope
            .alloc(ArenaValue::ItemStack {
                item_id: "minecraft:apple".to_string(),
                count: 3,
                damage: 0,
            })
            .expect("alloc");
        assert!(scope.get(handle).is_ok());
        handle
    });
    let error = bridge.dispatch(|scope| scope.get(second_handle).unwrap_err());
    assert_eq!(error, ArenaError::StaleHandle);
    assert_eq!(bridge.dispatches(), 4);
}

// ---------------------------------------------------------------------------
// 5. The pipeline's ABI table mirrors the runtime's own constants
// ---------------------------------------------------------------------------

#[test]
fn abi_entry_table_mirrors_the_runtime_abi() {
    assert_eq!(TIER2_ABI_REV, EVENT_HOOK_CONTRACT_REV);
    assert_eq!(MEGU_ON_EVENT_ENTRY.export_name, EXPORT_ON_EVENT);
    let names: Vec<&str> = MEGU_V1_ENTRIES
        .iter()
        .map(|entry| entry.export_name)
        .collect();
    for expected in [
        EXPORT_ON_LOAD,
        EXPORT_ON_TICK,
        EXPORT_ON_EVENT,
        EXPORT_ON_BLOCK_INTERACT,
    ] {
        assert!(
            names.contains(&expected),
            "{expected} missing from the pipeline ABI table"
        );
    }
    // The runtime spells its event export `(i32, i32) -> i32`; the pipeline's
    // row must be the same shape and the same value bytes.
    assert_eq!(
        MEGU_ON_EVENT_ENTRY
            .params
            .iter()
            .map(|value| value.byte())
            .collect::<Vec<u8>>(),
        vec![0x7F, 0x7F]
    );
    assert_eq!(MEGU_ON_EVENT_ENTRY.result.map(|value| value.byte()), Some(0x7F));
    assert_eq!(EVENT_RESULT_ALLOW, 0);
    assert_eq!(EVENT_RESULT_CANCEL, 1);
}

// ---------------------------------------------------------------------------
// 6. The cache identity is the exact class/method/descriptor/ABI tuple
// ---------------------------------------------------------------------------

#[test]
fn cache_identity_separates_methods_and_abi_revisions() {
    let dir = temp_dir("identity");
    let cache = WasmAotCache::open(&dir, 1024 * 1024).expect("open");
    let bytes = seedprotect_class();
    let report = compile(&Tier2ModCompiler::new(cache), &bytes);
    let hook = &report.hooks()[0];
    let key = WasmAotCacheKey {
        jar_sha256: [0x5A; 32],
        class_name: hook.class_name.clone(),
        method_name: hook.method_name.clone(),
        method_desc: hook.method_descriptor.clone(),
        abi_rev: TIER2_ABI_REV,
    };
    let path = cache.entry_path(&key);
    assert!(path.is_file(), "the entry lives under the derived key");
    assert_eq!(cache_entries(&dir), vec![path]);

    // A different method or ABI revision is a different identity.
    let mut other = key.clone();
    other.method_name = "onFarmlandTrample".to_string();
    assert_eq!(cache.get(&other).expect("miss"), None);
    let mut bumped = key;
    bumped.abi_rev = TIER2_ABI_REV + 1;
    assert_eq!(cache.get(&bumped).expect("miss"), None);

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 7. A `WasmMod` (non-supervisor) load also works
// ---------------------------------------------------------------------------

#[test]
fn emitted_module_also_runs_through_wasm_mod_directly() {
    let dir = temp_dir("wasmmod");
    let cache = WasmAotCache::open(&dir, 1024 * 1024).expect("open");
    let report = compile(&Tier2ModCompiler::new(cache), &seedprotect_class());
    let hook = &report.hooks()[0];

    let mut host = RecordingHost::default();
    let mut guest = WasmMod::from_wasm(
        &hook.wasm_bytes,
        Box::new(RecordingHost::default()),
        CapabilitySet::NONE.granted(Capability::EntityEvents),
        ModConfig::default(),
    )
    .expect("module loads");
    assert_eq!(guest.abi_version(), 1);
    assert!(guest.has_export(EXPORT_ON_EVENT));
    assert_eq!(guest.on_event(1, 11).expect("event runs"), EVENT_RESULT_ALLOW);
    // The boxed host is owned by the guest, so drive the supervisor path for
    // the host-observation assertion (the supervisor borrows the host).
    let mut supervisor = PluginSupervisor::new(PluginKvLimits::default());
    supervisor
        .load_plugin("seedprotect", &hook.wasm_bytes, plugin_config(), &mut host)
        .expect("load");
    let report = supervisor.dispatch_event(&mut host, 1, 11);
    assert_eq!(report.outcomes[0].result, Ok(EVENT_RESULT_ALLOW));
    assert_eq!(host.hurts, vec![(11, 2.0)]);

    let _ = std::fs::remove_dir_all(&dir);
}
