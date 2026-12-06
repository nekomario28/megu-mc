// SPDX-License-Identifier: LGPL-3.0-or-later

//! End-to-end Tier-2 tests: a real JVMS §4 `.class` goes through the static bus
//! lifter, the widened verifier, the WebAssembly lowering, the `MWC1` AOT cache
//! and finally `megu-wasm-mod-runtime`'s `PluginSupervisor` — with **no JVM
//! anywhere in the path**.
//!
//! The fixtures are hand-assembled class files (no `javac`, no JVM, no external
//! crates) whose bytecode is copied from `javap -c` of the real
//! `seedprotect-1.0.0.jar`:
//!
//! ```text
//! @Mod("seedprotect")
//! public final class SeedProtectMod {
//!     public SeedProtectMod() { NeoForge.EVENT_BUS.register(this); }
//!     @SubscribeEvent
//!     public void onFarmlandTrample(BlockEvent.FarmlandTrampleEvent event) {
//!         event.setCanceled(true);
//!     }
//! }
//! ```
//!
//! Two seams were closed for that shape to run in WASM:
//!
//! 1. `emit_wasm_from_verified`'s **entry trampoline** provides the
//!    `megu_on_event(i32, i32) -> i32` export around the `(L<event>;)V`
//!    handler, passing the ABI's `ctx` handle as the event and returning the
//!    host's cancellation flag as the entry status.
//! 2. The lowering binds the rev-3 import contract
//!    (`host_event_get_i32` / `host_event_set_i32` / `host_event_get_f32` /
//!    `host_event_set_f32` / `host_event_cancel` /
//!    `host_entity_get_health` / `host_entity_set_health` /
//!    `host_entity_hurt`), which is what `HostBinding::resolve` actually
//!    accepts at instantiation.
//!
//! The real-JAR test at the end extracts `com/seedprotect/SeedProtectMod.class`
//! straight out of `compat/neoforge-events/.cache/seedprotect-1.0.0.jar` and
//! proves the unmodified Modrinth artifact cancels farmland trample with zero
//! escalations.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use mod_adapter_core::bytecode_subset_vm::{
    parse_class_methods, verify_wide_method, REV3_EVENT_FIELD_CANCELLED, REV3_EVENT_FIELD_DAMAGE,
    REV3_EVENT_FIELD_ENTITY_HANDLE, REV3_EVENT_FIELD_PLAYER_HANDLE,
};
use mod_adapter_core::tier2_arena_cache::{
    ArenaBudget, ArenaError, ArenaValue, WasmAotCache, WasmAotCacheKey,
};
use mod_adapter_core::tier2_wasm_pipeline::{
    Tier2CompileReport, Tier2CompileRequest, Tier2Diagnostic, Tier2HookRuntimeBridge,
    Tier2ModCompiler, Tier3EscalationReason, MEGU_ON_EVENT_ENTRY, MEGU_V1_ENTRIES, TIER2_ABI_REV,
};
use megu_wasm_mod_runtime::{
    Capability, CapabilitySet, MeguHost, ModConfig, PluginConfig, PluginKvLimits,
    PluginSupervisor, WasmMod, EVENT_FIELD_CANCELLED, EVENT_FIELD_DAMAGE,
    EVENT_FIELD_ENTITY_HANDLE, EVENT_FIELD_PLAYER_HANDLE, EVENT_HOOK_CONTRACT_REV,
    EVENT_RESULT_ALLOW, EVENT_RESULT_CANCEL, EXPORT_ON_BLOCK_INTERACT, EXPORT_ON_EVENT,
    EXPORT_ON_LOAD, EXPORT_ON_TICK, IMPORT_ENTITY_GET_HEALTH, IMPORT_ENTITY_HURT,
    IMPORT_ENTITY_SET_HEALTH, IMPORT_EVENT_CANCEL, IMPORT_EVENT_GET_F32, IMPORT_EVENT_GET_I32,
    IMPORT_EVENT_SET_F32, IMPORT_EVENT_SET_I32,
};

// ---------------------------------------------------------------------------
// JVMS §6 opcodes used by the fixtures
// ---------------------------------------------------------------------------

const ALOAD_0: u8 = 0x2A;
const ALOAD_1: u8 = 0x2B;
const ICONST_0: u8 = 0x03;
const ICONST_1: u8 = 0x04;
const FCONST_1: u8 = 0x0C;
const FCONST_2: u8 = 0x0D;
const DUP: u8 = 0x59;
const FSUB: u8 = 0x66;
const FMUL: u8 = 0x6A;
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

fn ldc(index: u16) -> Vec<u8> {
    vec![0x12, index as u8]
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

    /// `CONSTANT_Float` (4).
    fn float(&mut self, value: f32) -> u16 {
        let mut entry = vec![4u8];
        entry.extend_from_slice(&value.to_bits().to_be_bytes());
        self.push(entry)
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
const TRAMPLE_EVENT: &str = "net/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent";
const TRAMPLE_DESC: &str =
    "(Lnet/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent;)V";
const DAMAGE_EVENT: &str = "net/neoforged/neoforge/event/entity/living/LivingDamageEvent$Pre";
const DAMAGE_DESC: &str =
    "(Lnet/neoforged/neoforge/event/entity/living/LivingDamageEvent$Pre;)V";
const BREAK_EVENT: &str = "net/neoforged/neoforge/event/level/BlockEvent$BreakEvent";
const BREAK_DESC: &str = "(Lnet/neoforged/neoforge/event/level/BlockEvent$BreakEvent;)V";
/// A symbolic (non-NeoForge) event class: `megu/api/Event` is the subset's own
/// clean event surface and carries `cancel()V`.
const SYMBOLIC_EVENT: &str = "megu/api/Event";
const SYMBOLIC_DESC: &str = "(Lmegu/api/Event;)V";

/// `super(); NeoForge.EVENT_BUS.register(this);` — byte-identical to
/// `javap -c` of the real `SeedProtectMod` constructor (`register` returns
/// `void` there, so nothing is popped).
fn bus_registering_constructor(fixture: &mut ClassFixture) -> Vec<u8> {
    let super_init = fixture.pool.member(10, "java/lang/Object", "<init>", "()V");
    let event_bus = fixture
        .pool
        .member(9, NEOFORGE_OWNER, "EVENT_BUS", EVENT_BUS_DESC);
    let register = fixture
        .pool
        .member(11, EVENT_BUS_OWNER, "register", "(Ljava/lang/Object;)V");
    let mut code = vec![ALOAD_0];
    code.extend_from_slice(&invokespecial(super_init));
    code.extend_from_slice(&getstatic(event_bus));
    code.push(ALOAD_0);
    code.extend_from_slice(&invokeinterface(register, 2));
    code.push(RETURN);
    code
}

fn mod_constructor(fixture: &mut ClassFixture) -> FixtureMethod {
    let constructor = bus_registering_constructor(fixture);
    FixtureMethod {
        access: 0x0001,
        name: "<init>".to_string(),
        descriptor: "()V".to_string(),
        annotations: Vec::new(),
        code: Some(constructor),
        max_stack: 2,
        max_locals: 1,
    }
}

fn subscribe_handler(
    fixture: &mut ClassFixture,
    name: &str,
    descriptor: &str,
    code: Vec<u8>,
    max_stack: u16,
    max_locals: u16,
) -> FixtureMethod {
    let subscribe = fixture.annotation(SUBSCRIBE_EVENT_ANNOTATION, &[]);
    FixtureMethod {
        access: 0x0001,
        name: name.to_string(),
        descriptor: descriptor.to_string(),
        annotations: vec![subscribe],
        code: Some(code),
        max_stack,
        max_locals,
    }
}

/// The exact `seedprotect-1.0.0.jar` shape: `@Mod` entrypoint, bus-registering
/// constructor, and `onFarmlandTrample(event) { event.setCanceled(true); }`.
fn seedprotect_class() -> Vec<u8> {
    let mut fixture = ClassFixture::new("com/seedprotect/SeedProtectMod");
    let mod_value = string_element(&mut fixture.pool, "seedprotect");
    let mod_annotation = fixture.annotation(MOD_ANNOTATION, &[("value", mod_value)]);
    fixture.class_annotations.push(mod_annotation);
    let constructor = mod_constructor(&mut fixture);
    fixture.add_method(constructor);

    // javap: aload_1; iconst_1; invokevirtual setCanceled(Z)V; return
    let set_canceled = fixture
        .pool
        .member(10, TRAMPLE_EVENT, "setCanceled", "(Z)V");
    let mut handler = vec![ALOAD_1, ICONST_1];
    handler.extend_from_slice(&invokevirtual(set_canceled));
    handler.push(RETURN);
    let handler = subscribe_handler(
        &mut fixture,
        "onFarmlandTrample",
        TRAMPLE_DESC,
        handler,
        2,
        2,
    );
    fixture.add_method(handler);
    fixture.bytes()
}

/// `onFarmlandTrample(event) { event.setCanceled(false); }` — the flag write is
/// unconditional but the *value* is not, so the entry status must report the
/// host's flag rather than a constant.
fn uncancel_class() -> Vec<u8> {
    let mut fixture = ClassFixture::new("com/example/Uncancel");
    let mod_value = string_element(&mut fixture.pool, "uncancel");
    let mod_annotation = fixture.annotation(MOD_ANNOTATION, &[("value", mod_value)]);
    fixture.class_annotations.push(mod_annotation);
    let constructor = mod_constructor(&mut fixture);
    fixture.add_method(constructor);

    let set_canceled = fixture
        .pool
        .member(10, TRAMPLE_EVENT, "setCanceled", "(Z)V");
    let mut handler = vec![ALOAD_1, ICONST_0];
    handler.extend_from_slice(&invokevirtual(set_canceled));
    handler.push(RETURN);
    let handler = subscribe_handler(
        &mut fixture,
        "onFarmlandTrample",
        TRAMPLE_DESC,
        handler,
        2,
        2,
    );
    fixture.add_method(handler);
    fixture.bytes()
}

/// `onDamage(event) { event.setNewDamage(event.getNewDamage() * 0.5F); }` —
/// the rev-3 `host_event_get_f32`/`host_event_set_f32` damage field.
fn damage_hook_class() -> Vec<u8> {
    let mut fixture = ClassFixture::new("com/example/DamageHook");
    let mod_value = string_element(&mut fixture.pool, "damagehook");
    let mod_annotation = fixture.annotation(MOD_ANNOTATION, &[("value", mod_value)]);
    fixture.class_annotations.push(mod_annotation);
    let constructor = mod_constructor(&mut fixture);
    fixture.add_method(constructor);

    let get_new = fixture
        .pool
        .member(10, DAMAGE_EVENT, "getNewDamage", "()F");
    let set_new = fixture
        .pool
        .member(10, DAMAGE_EVENT, "setNewDamage", "(F)V");
    let half = fixture.pool.float(0.5);
    let mut handler = vec![ALOAD_1, ALOAD_1];
    handler.extend_from_slice(&invokevirtual(get_new));
    handler.extend_from_slice(&ldc(half));
    handler.push(FMUL);
    handler.extend_from_slice(&invokevirtual(set_new));
    handler.push(RETURN);
    let handler = subscribe_handler(
        &mut fixture,
        "onDamage",
        DAMAGE_DESC,
        handler,
        3,
        2,
    );
    fixture.add_method(handler);
    fixture.bytes()
}

/// `onBreak(event) { Player p = event.getPlayer(); p.setHealth(p.getHealth() - 1.0F); }`
/// — the rev-3 player-handle field plus the entity health imports.
fn player_health_class() -> Vec<u8> {
    let mut fixture = ClassFixture::new("com/example/BreakHook");
    let mod_value = string_element(&mut fixture.pool, "breakhook");
    let mod_annotation = fixture.annotation(MOD_ANNOTATION, &[("value", mod_value)]);
    fixture.class_annotations.push(mod_annotation);
    let constructor = mod_constructor(&mut fixture);
    fixture.add_method(constructor);

    let get_player = fixture.pool.member(
        10,
        BREAK_EVENT,
        "getPlayer",
        "()Lnet/minecraft/world/entity/player/Player;",
    );
    let get_health = fixture.pool.member(
        10,
        "net/minecraft/world/entity/player/Player",
        "getHealth",
        "()F",
    );
    let set_health = fixture.pool.member(
        10,
        "net/minecraft/world/entity/player/Player",
        "setHealth",
        "(F)V",
    );
    let mut handler = vec![ALOAD_1];
    handler.extend_from_slice(&invokevirtual(get_player));
    handler.push(DUP);
    handler.extend_from_slice(&invokevirtual(get_health));
    handler.push(FCONST_1);
    handler.push(FSUB);
    handler.extend_from_slice(&invokevirtual(set_health));
    handler.push(RETURN);
    let handler = subscribe_handler(
        &mut fixture,
        "onBreak",
        BREAK_DESC,
        handler,
        3,
        2,
    );
    fixture.add_method(handler);
    fixture.bytes()
}

/// `onEvent(event) { event.cancel(); }` — the rev-3 `host_event_cancel` import.
fn cancel_hook_class() -> Vec<u8> {
    let mut fixture = ClassFixture::new("com/example/CancelHook");
    let mod_value = string_element(&mut fixture.pool, "cancelhook");
    let mod_annotation = fixture.annotation(MOD_ANNOTATION, &[("value", mod_value)]);
    fixture.class_annotations.push(mod_annotation);
    let constructor = mod_constructor(&mut fixture);
    fixture.add_method(constructor);

    let cancel = fixture.pool.member(10, SYMBOLIC_EVENT, "cancel", "()V");
    let mut handler = vec![ALOAD_1];
    handler.extend_from_slice(&invokevirtual(cancel));
    handler.push(RETURN);
    let handler = subscribe_handler(
        &mut fixture,
        "onEvent",
        SYMBOLIC_DESC,
        handler,
        1,
        2,
    );
    fixture.add_method(handler);
    fixture.bytes()
}

/// `onEvent(event) { event.getPos(); }` — an accessor contract rev 3 does not
/// bind, so it must escalate instead of emitting an unbound import.
fn block_pos_hook_class() -> Vec<u8> {
    let mut fixture = ClassFixture::new("com/example/PosHook");
    let mod_value = string_element(&mut fixture.pool, "poshook");
    let mod_annotation = fixture.annotation(MOD_ANNOTATION, &[("value", mod_value)]);
    fixture.class_annotations.push(mod_annotation);
    let constructor = mod_constructor(&mut fixture);
    fixture.add_method(constructor);

    let get_pos = fixture
        .pool
        .member(10, TRAMPLE_EVENT, "getPos", "()Lnet/minecraft/core/BlockPos;");
    let mut handler = vec![ALOAD_1];
    handler.extend_from_slice(&invokevirtual(get_pos));
    handler.push(POP);
    handler.push(RETURN);
    let handler = subscribe_handler(
        &mut fixture,
        "onFarmlandTrample",
        TRAMPLE_DESC,
        handler,
        1,
        2,
    );
    fixture.add_method(handler);
    fixture.bytes()
}

/// A Megu-native mod that declares the `megu_on_event` entry itself
/// (`public static int megu_on_event(int hookId, Entity ctx)`), which needs no
/// trampoline: the descriptor already spells the ABI shape.
fn declared_entry_class() -> Vec<u8> {
    let mut fixture = ClassFixture::new("com/example/DeclaredEntry");
    let mod_value = string_element(&mut fixture.pool, "declaredentry");
    let mod_annotation = fixture.annotation(MOD_ANNOTATION, &[("value", mod_value)]);
    fixture.class_annotations.push(mod_annotation);
    let constructor = mod_constructor(&mut fixture);
    fixture.add_method(constructor);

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
    fixture.add_method(FixtureMethod {
        access: 0x0009,
        name: "megu_on_event".to_string(),
        descriptor: "(ILnet/minecraft/world/entity/Entity;)I".to_string(),
        annotations: Vec::new(),
        code: Some(code),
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

    let super_init = fixture.pool.member(10, "java/lang/Object", "<init>", "()V");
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

    let handler = subscribe_handler(
        &mut fixture,
        "onFarmlandTrample",
        TRAMPLE_DESC,
        vec![RETURN],
        0,
        2,
    );
    fixture.add_method(handler);
    fixture.bytes()
}

// ---------------------------------------------------------------------------
// Host + temp-dir helpers
// ---------------------------------------------------------------------------

/// One rev-3 host import call: `(import, first_argument, field_id)`; the field
/// id is `-1` for calls without a field selector, and the first argument is the
/// context/entity handle.
type HostCall = (&'static str, i32, i32);

/// One rev-3 field/entity write: `(import, context, field_id, value)`.
type HostWrite = (&'static str, i32, i32, f32);

/// Records every rev-3 call the guest makes, so a test asserts the exact
/// contract traffic rather than only the aggregate verdict.
#[derive(Default)]
struct RecordingHost {
    hurts: Vec<(i32, f32)>,
    cancelled: Vec<i32>,
    damage: f32,
    health: f32,
    entity_handle: i32,
    player_handle: i32,
    calls: Vec<HostCall>,
    writes: Vec<HostWrite>,
}

impl MeguHost for RecordingHost {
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
        self.calls.push((IMPORT_EVENT_GET_I32, ctx, field_id));
        if field_id == EVENT_FIELD_CANCELLED {
            i32::from(self.cancelled.contains(&ctx))
        } else if field_id == EVENT_FIELD_PLAYER_HANDLE {
            self.player_handle
        } else if field_id == EVENT_FIELD_ENTITY_HANDLE {
            self.entity_handle
        } else {
            0
        }
    }

    fn event_set_i32(&mut self, ctx: i32, field_id: i32, value: i32) -> i32 {
        self.calls.push((IMPORT_EVENT_SET_I32, ctx, field_id));
        if field_id != EVENT_FIELD_CANCELLED {
            return -1;
        }
        self.writes
            .push((IMPORT_EVENT_SET_I32, ctx, field_id, value as f32));
        if value != 0 {
            if !self.cancelled.contains(&ctx) {
                self.cancelled.push(ctx);
            }
        } else {
            self.cancelled.retain(|existing| *existing != ctx);
        }
        0
    }

    fn event_get_f32(&mut self, ctx: i32, field_id: i32) -> f32 {
        self.calls.push((IMPORT_EVENT_GET_F32, ctx, field_id));
        if field_id == EVENT_FIELD_DAMAGE {
            self.damage
        } else {
            0.0
        }
    }

    fn event_set_f32(&mut self, ctx: i32, field_id: i32, value: f32) -> i32 {
        self.calls.push((IMPORT_EVENT_SET_F32, ctx, field_id));
        if field_id != EVENT_FIELD_DAMAGE {
            return -1;
        }
        self.writes
            .push((IMPORT_EVENT_SET_F32, ctx, field_id, value));
        self.damage = value;
        0
    }

    fn event_cancel(&mut self, ctx: i32) -> i32 {
        self.calls.push((IMPORT_EVENT_CANCEL, ctx, -1));
        if !self.cancelled.contains(&ctx) {
            self.cancelled.push(ctx);
        }
        0
    }

    fn entity_get_health(&mut self, entity_handle: i32) -> f32 {
        self.calls
            .push((IMPORT_ENTITY_GET_HEALTH, entity_handle, -1));
        self.health
    }

    fn entity_set_health(&mut self, entity_handle: i32, health: f32) -> i32 {
        self.calls
            .push((IMPORT_ENTITY_SET_HEALTH, entity_handle, -1));
        self.writes
            .push((IMPORT_ENTITY_SET_HEALTH, entity_handle, -1, health));
        self.health = health;
        0
    }

    fn entity_hurt(&mut self, entity_handle: i32, amount: f32) -> i32 {
        self.calls.push((IMPORT_ENTITY_HURT, entity_handle, -1));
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
    let dir = std::env::temp_dir().join(format!("megu-tier2-{}-{unique}-{label}", std::process::id()));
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

fn compiler_in(label: &str) -> (PathBuf, Tier2ModCompiler) {
    let dir = temp_dir(label);
    let cache = WasmAotCache::open(&dir, 1024 * 1024).expect("open cache");
    (dir, Tier2ModCompiler::new(cache))
}

/// Assert a compile is zero-JVM-ready with exactly one diagnostic-free hook and
/// return that hook's module bytes.
fn compile_one_hook(report: &Tier2CompileReport) -> Vec<u8> {
    assert!(
        report.is_zero_jvm_ready(),
        "expected ZeroJvmReady, escalations: {:?}",
        report.escalations()
    );
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    assert_eq!(report.hooks().len(), 1, "one lifted hook compiles");
    report.hooks()[0].wasm_bytes.clone()
}

// ---------------------------------------------------------------------------
// 1. The real seedprotect shape: zero escalations, cancelled dispatch
// ---------------------------------------------------------------------------

#[test]
fn seedprotect_shaped_mod_runs_zero_jvm_end_to_end() {
    let (dir, compiler) = compiler_in("seedprotect");
    let bytes = seedprotect_class();

    // -- Run 1: cold cache, verify + lower + store -------------------------
    let first = compile(&compiler, &bytes);
    assert_eq!(first.class_name, "com.seedprotect.SeedProtectMod");
    assert!(
        first.is_zero_jvm_ready(),
        "the real handler must need no JVM: {:?}",
        first.escalations()
    );
    assert!(
        first.escalations().is_empty(),
        "zero escalations: {:?}",
        first.escalations()
    );
    assert!(first.diagnostics.is_empty(), "cold cache is not a diagnostic");
    let hooks = first.hooks();
    assert_eq!(hooks.len(), 1);
    let hook = &hooks[0];
    assert_eq!(hook.method_name, "onFarmlandTrample");
    assert_eq!(hook.method_descriptor, TRAMPLE_DESC);
    assert_eq!(hook.export_name, EXPORT_ON_EVENT);
    assert!(!hook.cache_hit, "run 1 must miss");
    assert_eq!(
        hook.required_imports,
        vec![
            IMPORT_EVENT_SET_I32.to_string(),
            IMPORT_EVENT_GET_I32.to_string()
        ],
        "the handler writes the flag through host_event_set_i32 and the \
         trampoline reads it back through host_event_get_i32"
    );
    assert!(hook.wasm_bytes.starts_with(b"\0asm\x01\0\0\0"));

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
    assert_eq!(report.outcomes[0].result, Ok(EVENT_RESULT_CANCEL));
    assert!(
        report.cancelled,
        "the lifted handler cancelled the trample event"
    );
    // The host saw the exact field write and the exact flag read, on the exact
    // context handle the host itself passed.
    assert_eq!(host.cancelled, vec![7]);
    assert_eq!(
        host.writes,
        vec![(IMPORT_EVENT_SET_I32, 7, EVENT_FIELD_CANCELLED, 1.0)]
    );
    assert_eq!(
        host.calls,
        vec![
            (IMPORT_EVENT_SET_I32, 7, EVENT_FIELD_CANCELLED),
            (IMPORT_EVENT_GET_I32, 7, EVENT_FIELD_CANCELLED),
        ]
    );

    // A second dispatch is independent: the same handler cancels the next
    // event handle as well, and nothing leaks between dispatches.
    let again = supervisor.dispatch_event(&mut host, 1, 8);
    assert!(again.cancelled);
    assert_eq!(host.cancelled, vec![7, 8]);

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 2. The real Modrinth JAR, straight out of its `.class` bytes
// ---------------------------------------------------------------------------

#[test]
fn real_seedprotect_jar_runs_zero_jvm() {
    let jar = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("compat/neoforge-events/.cache/seedprotect-1.0.0.jar");
    if !jar.is_file() {
        eprintln!("skipping: {} is not present", jar.display());
        return;
    }
    let archive = std::fs::read(&jar).expect("read seedprotect jar");
    let index = megu_core::zip_archive::ZipSliceIndex::open(&archive).expect("index jar");
    let class_bytes = index
        .read_entry("com/seedprotect/SeedProtectMod.class", 1 << 20)
        .expect("read the real mod class");

    // The real handler body verifies against the NeoForge event data, so the
    // pipeline's verdict below is about the lowering, not the allowlist.
    let class = parse_class_methods(&class_bytes).expect("parse the real class");
    assert_eq!(class.class_name, "com/seedprotect/SeedProtectMod");
    verify_wide_method(&class, "onFarmlandTrample", TRAMPLE_DESC)
        .expect("the real seedprotect handler verifies");

    let (dir, compiler) = compiler_in("real-jar");
    let report = compile(&compiler, &class_bytes);
    assert_eq!(report.class_name, "com.seedprotect.SeedProtectMod");
    assert!(
        report.is_zero_jvm_ready(),
        "the unmodified Modrinth JAR must need no JVM: {:?}",
        report.escalations()
    );
    assert_eq!(report.hooks().len(), 1, "one lifted @SubscribeEvent handler");
    let hook = &report.hooks()[0];
    assert_eq!(hook.method_name, "onFarmlandTrample");
    assert_eq!(hook.export_name, EXPORT_ON_EVENT);
    assert_eq!(
        hook.required_imports,
        vec![
            IMPORT_EVENT_SET_I32.to_string(),
            IMPORT_EVENT_GET_I32.to_string()
        ]
    );

    let mut supervisor = PluginSupervisor::new(PluginKvLimits::default());
    let mut host = RecordingHost::default();
    supervisor
        .load_plugin("seedprotect", &hook.wasm_bytes, plugin_config(), &mut host)
        .expect("the real JAR's module loads");
    let dispatch = supervisor.dispatch_event(&mut host, 1, 21);
    assert_eq!(dispatch.outcomes[0].result, Ok(EVENT_RESULT_CANCEL));
    assert!(dispatch.cancelled, "real seedprotect cancels farmland trample");
    assert_eq!(host.cancelled, vec![21]);

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 3. The cancellation flag is reported from the host, not assumed
// ---------------------------------------------------------------------------

#[test]
fn entry_status_reports_the_host_flag_not_a_constant() {
    let (dir, compiler) = compiler_in("uncancel");
    let hook_bytes = compile_one_hook(&compile(&compiler, &uncancel_class()));

    let mut supervisor = PluginSupervisor::new(PluginKvLimits::default());
    let mut host = RecordingHost::default();
    supervisor
        .load_plugin("uncancel", &hook_bytes, plugin_config(), &mut host)
        .expect("load");
    let report = supervisor.dispatch_event(&mut host, 1, 5);
    assert_eq!(report.outcomes[0].result, Ok(EVENT_RESULT_ALLOW));
    assert!(
        !report.cancelled,
        "setCanceled(false) must not report cancellation even though it wrote \
         the flag"
    );
    assert!(host.cancelled.is_empty());
    assert_eq!(
        host.writes,
        vec![(IMPORT_EVENT_SET_I32, 5, EVENT_FIELD_CANCELLED, 0.0)]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 4. Damage and player health ride the rev-3 event/entity fields
// ---------------------------------------------------------------------------

#[test]
fn damage_hook_rewrites_the_rev3_damage_field() {
    let (dir, compiler) = compiler_in("damage");
    let report = compile(&compiler, &damage_hook_class());
    let hook_bytes = compile_one_hook(&report);
    assert_eq!(
        report.hooks()[0].required_imports,
        vec![
            IMPORT_EVENT_GET_F32.to_string(),
            IMPORT_EVENT_SET_F32.to_string()
        ],
        "a damage-only body never reads the cancellation flag"
    );

    let mut supervisor = PluginSupervisor::new(PluginKvLimits::default());
    let mut host = RecordingHost {
        damage: 8.0,
        ..Default::default()
    };
    supervisor
        .load_plugin("damage", &hook_bytes, plugin_config(), &mut host)
        .expect("load");
    let dispatch = supervisor.dispatch_event(&mut host, 2, 4);
    assert_eq!(dispatch.outcomes[0].result, Ok(EVENT_RESULT_ALLOW));
    assert!(!dispatch.cancelled);
    assert_eq!(host.damage, 4.0, "damage halved through host_event_set_f32");
    assert_eq!(
        host.calls,
        vec![
            (IMPORT_EVENT_GET_F32, 4, EVENT_FIELD_DAMAGE),
            (IMPORT_EVENT_SET_F32, 4, EVENT_FIELD_DAMAGE),
        ]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn player_health_round_trips_through_the_rev3_entity_imports() {
    let (dir, compiler) = compiler_in("player-health");
    let report = compile(&compiler, &player_health_class());
    let hook_bytes = compile_one_hook(&report);
    assert_eq!(
        report.hooks()[0].required_imports,
        vec![
            IMPORT_EVENT_GET_I32.to_string(),
            IMPORT_ENTITY_GET_HEALTH.to_string(),
            IMPORT_ENTITY_SET_HEALTH.to_string()
        ]
    );

    let mut supervisor = PluginSupervisor::new(PluginKvLimits::default());
    let mut host = RecordingHost {
        player_handle: 42,
        health: 20.0,
        ..Default::default()
    };
    supervisor
        .load_plugin("breakhook", &hook_bytes, plugin_config(), &mut host)
        .expect("load");
    let dispatch = supervisor.dispatch_event(&mut host, 3, 6);
    assert_eq!(dispatch.outcomes[0].result, Ok(EVENT_RESULT_ALLOW));
    assert!(!dispatch.cancelled);
    assert_eq!(host.health, 19.0, "health decremented through the entity imports");
    assert_eq!(
        host.calls,
        vec![
            (IMPORT_EVENT_GET_I32, 6, EVENT_FIELD_PLAYER_HANDLE),
            (IMPORT_ENTITY_GET_HEALTH, 42, -1),
            (IMPORT_ENTITY_SET_HEALTH, 42, -1),
        ]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cancel_hook_uses_the_rev3_cancel_import() {
    let (dir, compiler) = compiler_in("cancel");
    let report = compile(&compiler, &cancel_hook_class());
    let hook_bytes = compile_one_hook(&report);
    assert_eq!(
        report.hooks()[0].required_imports,
        vec![
            IMPORT_EVENT_CANCEL.to_string(),
            IMPORT_EVENT_GET_I32.to_string()
        ]
    );

    let mut supervisor = PluginSupervisor::new(PluginKvLimits::default());
    let mut host = RecordingHost::default();
    supervisor
        .load_plugin("cancelhook", &hook_bytes, plugin_config(), &mut host)
        .expect("load");
    let dispatch = supervisor.dispatch_event(&mut host, 4, 9);
    assert_eq!(dispatch.outcomes[0].result, Ok(EVENT_RESULT_CANCEL));
    assert!(dispatch.cancelled);
    assert_eq!(host.cancelled, vec![9]);
    assert_eq!(
        host.calls,
        vec![
            (IMPORT_EVENT_CANCEL, 9, -1),
            (IMPORT_EVENT_GET_I32, 9, EVENT_FIELD_CANCELLED),
        ]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 5. A call rev-3 does not bind escalates observably (never an unbound import)
// ---------------------------------------------------------------------------

#[test]
fn unbound_event_accessor_escalates_without_emitting_a_module() {
    let (dir, compiler) = compiler_in("pos-hook");
    let report = compile(&compiler, &block_pos_hook_class());
    assert!(!report.is_zero_jvm_ready());
    assert!(report.hooks().is_empty(), "no module may be emitted");
    let lowering_error = report
        .escalations()
        .iter()
        .find_map(|reason| match reason {
            Tier3EscalationReason::WasmLoweringFailed { handler, error } => {
                Some((handler.method_name.clone(), error.to_string()))
            }
            _ => None,
        })
        .expect("the accessor must escalate as a lowering failure");
    assert_eq!(lowering_error.0, "onFarmlandTrample");
    assert!(
        lowering_error.1.contains("object handle"),
        "the escalation names the missing rev-3 fact: {}",
        lowering_error.1
    );
    assert!(cache_entries(&dir).is_empty(), "nothing may be cached");

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 6. A class-declared ABI entry is exported as-is (no trampoline)
// ---------------------------------------------------------------------------

#[test]
fn declared_abi_entry_compiles_without_a_trampoline() {
    let (dir, compiler) = compiler_in("declared-entry");
    let report = compile(&compiler, &declared_entry_class());
    let hook_bytes = compile_one_hook(&report);
    let hook = &report.hooks()[0];
    assert_eq!(hook.method_name, "megu_on_event");
    assert_eq!(
        hook.required_imports,
        vec![IMPORT_ENTITY_HURT.to_string()]
    );

    let mut supervisor = PluginSupervisor::new(PluginKvLimits::default());
    let mut host = RecordingHost::default();
    supervisor
        .load_plugin("declaredentry", &hook_bytes, plugin_config(), &mut host)
        .expect("load");
    let dispatch = supervisor.dispatch_event(&mut host, 1, 7);
    assert_eq!(dispatch.outcomes[0].result, Ok(EVENT_RESULT_ALLOW));
    assert_eq!(host.hurts, vec![(7, 2.0)]);

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 7. A corrupt cache entry recovers observably
// ---------------------------------------------------------------------------

#[test]
fn corrupt_wasm_cache_entry_recovers_observably() {
    let (dir, compiler) = compiler_in("corrupt");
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
    let dispatch = supervisor.dispatch_event(&mut host, 1, 3);
    assert_eq!(dispatch.outcomes[0].result, Ok(EVENT_RESULT_CANCEL));
    assert!(dispatch.cancelled);

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 8. Reflective mod escalates fail-closed to Tier 3
// ---------------------------------------------------------------------------

#[test]
fn reflective_mod_escalates_fail_closed_to_tier3() {
    let (dir, compiler) = compiler_in("reflective");
    let report = compile(&compiler, &reflective_class());

    assert!(
        !report.is_zero_jvm_ready(),
        "a reflective constructor must not claim zero-JVM readiness"
    );
    // The only escalation is the constructor. The trivial handler body still
    // compiles into WASM: the outcome separates "this class needs the JVM to
    // be constructed" from "its events run in WASM", instead of discarding
    // both halves.
    assert_eq!(
        report.escalations().len(),
        1,
        "exactly the constructor escalates: {:?}",
        report.escalations()
    );
    assert!(
        matches!(
            report.escalations()[0],
            Tier3EscalationReason::NonTrivialConstructor { .. }
        ),
        "the constructor reason must be explicit: {:?}",
        report.escalations()
    );
    assert_eq!(report.hooks().len(), 1, "the handler still runs in WASM");
    assert_eq!(report.hooks()[0].method_name, "onFarmlandTrample");
    // Only that compiled hook is cached; the constructor produced nothing.
    assert_eq!(cache_entries(&dir).len(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 9. Arena handles never cross a dispatch boundary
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
// 10. The pipeline's ABI facts mirror the runtime's own constants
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
    // The field ids the lowering bakes into the guest are the runtime's own
    // ABI identifiers, not parallel numbers.
    assert_eq!(REV3_EVENT_FIELD_DAMAGE, EVENT_FIELD_DAMAGE);
    assert_eq!(REV3_EVENT_FIELD_ENTITY_HANDLE, EVENT_FIELD_ENTITY_HANDLE);
    assert_eq!(REV3_EVENT_FIELD_PLAYER_HANDLE, EVENT_FIELD_PLAYER_HANDLE);
    assert_eq!(REV3_EVENT_FIELD_CANCELLED, EVENT_FIELD_CANCELLED);
}

// ---------------------------------------------------------------------------
// 11. The cache identity is the exact class/method/descriptor/ABI tuple
// ---------------------------------------------------------------------------

#[test]
fn cache_identity_separates_methods_and_abi_revisions() {
    let (dir, compiler) = compiler_in("identity");
    let bytes = seedprotect_class();
    let report = compile(&compiler, &bytes);
    let hook = &report.hooks()[0];
    let key = WasmAotCacheKey {
        jar_sha256: [0x5A; 32],
        class_name: hook.class_name.clone(),
        method_name: hook.method_name.clone(),
        method_desc: hook.method_descriptor.clone(),
        abi_rev: TIER2_ABI_REV,
    };
    let path = compiler.cache().entry_path(&key);
    assert!(path.is_file(), "the entry lives under the derived key");
    assert_eq!(cache_entries(&dir), vec![path]);

    // A different method or ABI revision is a different identity.
    let mut other = key.clone();
    other.method_name = "onOtherTrample".to_string();
    assert_eq!(compiler.cache().get(&other).expect("miss"), None);
    let mut bumped = key;
    bumped.abi_rev = TIER2_ABI_REV + 1;
    assert_eq!(compiler.cache().get(&bumped).expect("miss"), None);

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 12. A `WasmMod` (non-supervisor) load also serves the rev-3 entry
// ---------------------------------------------------------------------------

#[test]
fn emitted_module_also_runs_through_wasm_mod_directly() {
    let (dir, compiler) = compiler_in("wasmmod");
    let report = compile(&compiler, &seedprotect_class());
    let hook = &report.hooks()[0];

    let mut guest = WasmMod::from_wasm(
        &hook.wasm_bytes,
        Box::new(RecordingHost::default()),
        CapabilitySet::NONE.granted(Capability::EntityEvents),
        ModConfig::default(),
    )
    .expect("module loads");
    assert_eq!(guest.abi_version(), 1);
    assert!(guest.has_export(EXPORT_ON_EVENT));
    // The host's flag is the entry status: the pristine `WasmMod` load reports
    // the cancellation the handler performed.
    assert_eq!(
        guest.on_event(1, 11).expect("event runs"),
        EVENT_RESULT_CANCEL
    );

    let _ = std::fs::remove_dir_all(&dir);
}
