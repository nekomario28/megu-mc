// SPDX-License-Identifier: LGPL-3.0-or-later

//! Contract revision 3: lifted event hooks (`megu_on_event`) and the
//! capability-gated `host_event_*` / `host_entity_*` imports.
//!
//! Every fixture is a real assembled `.wasm` binary driven through the
//! public runtime API — the same path a lifted `.class` hook takes: guest
//! reads/writes the host event context by well-known field id, returns the
//! allow/cancel convention, and the supervisor commits KV on success or
//! rolls it back and quarantines on a fault.

use std::cell::RefCell;
use std::rc::Rc;

use megu_wasm_mod_runtime::testutil::*;
use megu_wasm_mod_runtime::{
    Capability, CapabilitySet, LoadError, MeguHost, ModConfig, ModFault, PluginConfig,
    PluginSupervisor, ReloadError, Trap, WasmMod, EVENT_FIELD_DAMAGE, EVENT_FIELD_ENTITY_HANDLE,
    EVENT_FIELD_ITEM_COUNT, EVENT_HOOK_CONTRACT_REV, EVENT_RESULT_ALLOW, EVENT_RESULT_CANCEL,
    EXPORT_ABI_VERSION, EXPORT_ON_EVENT, IMPORT_ENTITY_GET_HEALTH, IMPORT_ENTITY_HURT,
    IMPORT_ENTITY_SET_HEALTH, IMPORT_EVENT_CANCEL, IMPORT_EVENT_GET_F32, IMPORT_EVENT_GET_I32,
    IMPORT_EVENT_SET_F32, IMPORT_EVENT_SET_I32, IMPORT_KV_GET, IMPORT_KV_SET,
};

// --------------------------------------------------------------- mock host --

#[derive(Default)]
struct EventHost {
    damage: f32,
    item_count: i32,
    entity_handle: i32,
    health: f32,
    /// `(ctx, field, value)` for every accepted `event_set_f32`.
    f32_writes: Vec<(i32, i32, f32)>,
    /// `(field, value)` for every accepted `event_set_i32`.
    i32_writes: Vec<(i32, i32)>,
    cancels: Vec<i32>,
    health_sets: Vec<(i32, f32)>,
    hurts: Vec<(i32, f32)>,
    /// Counts every event read so a denied call is provably never served.
    reads: usize,
}

impl MeguHost for EventHost {
    fn log(&mut self, _msg: &str) {}
    fn get_block(&mut self, _x: i32, _y: i32, _z: i32) -> i32 {
        0
    }
    fn set_block(&mut self, _x: i32, _y: i32, _z: i32, _state: i32) -> i32 {
        0
    }
    fn emit_chat(&mut self, _player_id: i32, _msg: &str) -> i32 {
        0
    }
    fn event_get_i32(&mut self, _ctx: i32, field_id: i32) -> i32 {
        self.reads += 1;
        match field_id {
            EVENT_FIELD_ITEM_COUNT => self.item_count,
            EVENT_FIELD_ENTITY_HANDLE => self.entity_handle,
            _ => 0,
        }
    }
    fn event_set_i32(&mut self, _ctx: i32, field_id: i32, value: i32) -> i32 {
        self.i32_writes.push((field_id, value));
        0
    }
    fn event_get_f32(&mut self, _ctx: i32, field_id: i32) -> f32 {
        self.reads += 1;
        match field_id {
            EVENT_FIELD_DAMAGE => self.damage,
            _ => 0.0,
        }
    }
    fn event_set_f32(&mut self, ctx: i32, field_id: i32, value: f32) -> i32 {
        self.f32_writes.push((ctx, field_id, value));
        0
    }
    fn event_cancel(&mut self, ctx: i32) -> i32 {
        self.cancels.push(ctx);
        0
    }
    fn entity_get_health(&mut self, _entity_handle: i32) -> f32 {
        self.health
    }
    fn entity_set_health(&mut self, entity_handle: i32, health: f32) -> i32 {
        self.health_sets.push((entity_handle, health));
        0
    }
    fn entity_hurt(&mut self, entity_handle: i32, amount: f32) -> i32 {
        self.hurts.push((entity_handle, amount));
        0
    }
}

/// `WasmMod` owns its host, so the observable host is shared behind an `Rc`.
struct SharedHost(Rc<RefCell<EventHost>>);

impl MeguHost for SharedHost {
    fn log(&mut self, msg: &str) {
        self.0.borrow_mut().log(msg);
    }
    fn get_block(&mut self, x: i32, y: i32, z: i32) -> i32 {
        self.0.borrow_mut().get_block(x, y, z)
    }
    fn set_block(&mut self, x: i32, y: i32, z: i32, state: i32) -> i32 {
        self.0.borrow_mut().set_block(x, y, z, state);
        0
    }
    fn emit_chat(&mut self, player_id: i32, msg: &str) -> i32 {
        self.0.borrow_mut().emit_chat(player_id, msg)
    }
    fn event_get_i32(&mut self, ctx: i32, field_id: i32) -> i32 {
        self.0.borrow_mut().event_get_i32(ctx, field_id)
    }
    fn event_set_i32(&mut self, ctx: i32, field_id: i32, value: i32) -> i32 {
        self.0.borrow_mut().event_set_i32(ctx, field_id, value)
    }
    fn event_get_f32(&mut self, ctx: i32, field_id: i32) -> f32 {
        self.0.borrow_mut().event_get_f32(ctx, field_id)
    }
    fn event_set_f32(&mut self, ctx: i32, field_id: i32, value: f32) -> i32 {
        self.0.borrow_mut().event_set_f32(ctx, field_id, value)
    }
    fn event_cancel(&mut self, ctx: i32) -> i32 {
        self.0.borrow_mut().event_cancel(ctx)
    }
    fn entity_get_health(&mut self, entity_handle: i32) -> f32 {
        self.0.borrow_mut().entity_get_health(entity_handle)
    }
    fn entity_set_health(&mut self, entity_handle: i32, health: f32) -> i32 {
        self.0.borrow_mut().entity_set_health(entity_handle, health)
    }
    fn entity_hurt(&mut self, entity_handle: i32, amount: f32) -> i32 {
        self.0.borrow_mut().entity_hurt(entity_handle, amount)
    }
}

// ----------------------------------------------------------- module builder --

const END: &[u8] = &[0x0B];
const DROP: &[u8] = &[0x1A];
const I32_ADD: &[u8] = &[0x6A];
const F32_ADD: &[u8] = &[0x92];
const F32_MUL: &[u8] = &[0x94];
/// `loop (br 0)` — unbounded guest work, only fuel can stop it.
const FOREVER: &[u8] = &[0x03, 0x40, 0x0C, 0x00, 0x0B];

fn abi_body() -> Vec<u8> {
    body(&[], &concat(&[&i32_const(1), END]))
}

fn entity_events() -> CapabilitySet {
    CapabilitySet::NONE.granted(Capability::EntityEvents)
}

/// A lifted damage hook: `damage = host_event_get_f32(ctx, DAMAGE) * 0.5`,
/// written back with `host_event_set_f32`, returning `STATUS_OK`.
fn damage_halving_mod() -> Vec<u8> {
    let abi_ty: (&[u8], &[u8]) = (&[], &[I32]);
    let event_ty: (&[u8], &[u8]) = (&[I32, I32], &[I32]);
    let get_f32_ty: (&[u8], &[u8]) = (&[I32, I32], &[F32]);
    let set_f32_ty: (&[u8], &[u8]) = (&[I32, I32, F32], &[I32]);

    let on_event = body(
        &[],
        &concat(&[
            // push the set_f32 arguments: (ctx, field, value)
            &local_get(1),
            &i32_const(EVENT_FIELD_DAMAGE),
            &local_get(1),
            &i32_const(EVENT_FIELD_DAMAGE),
            &call(0), // host_event_get_f32 -> f32
            &f32_const(0.5),
            F32_MUL,
            &call(1), // host_event_set_f32 -> i32
            DROP,
            &i32_const(EVENT_RESULT_ALLOW),
            END,
        ]),
    );

    module(&[
        types_sec(&[abi_ty, event_ty, get_f32_ty, set_f32_ty]),
        import_funcs_sec(&[
            ("megu_v1", IMPORT_EVENT_GET_F32, 2),
            ("env", IMPORT_EVENT_SET_F32, 3),
        ]),
        func_sec(&[0, 1]),
        export_sec(&[
            (EXPORT_ABI_VERSION, KIND_FUNC, 2),
            (EXPORT_ON_EVENT, KIND_FUNC, 3),
        ]),
        code_sec(&[abi_body(), on_event]),
    ])
}

/// A lifted block hook that vetoes the interaction: it cancels the event
/// context and reports `EVENT_RESULT_CANCEL`.
fn cancel_mod() -> Vec<u8> {
    let abi_ty: (&[u8], &[u8]) = (&[], &[I32]);
    let event_ty: (&[u8], &[u8]) = (&[I32, I32], &[I32]);
    let cancel_ty: (&[u8], &[u8]) = (&[I32], &[I32]);

    let on_event = body(
        &[],
        &concat(&[
            &local_get(1),
            &call(0), // host_event_cancel -> i32
            DROP,
            &i32_const(EVENT_RESULT_CANCEL),
            END,
        ]),
    );

    module(&[
        types_sec(&[abi_ty, event_ty, cancel_ty]),
        import_funcs_sec(&[("megu_v1", IMPORT_EVENT_CANCEL, 2)]),
        func_sec(&[0, 1]),
        export_sec(&[
            (EXPORT_ABI_VERSION, KIND_FUNC, 1),
            (EXPORT_ON_EVENT, KIND_FUNC, 2),
        ]),
        code_sec(&[abi_body(), on_event]),
    ])
}

/// Writes the plugin KV key `"k"` during `megu_on_load`, then reads an event
/// field during `megu_on_event` — the shape that proves a staged candidate
/// never reaches guest code and that an event-time trap rolls the write back.
fn kv_then_event_mod() -> Vec<u8> {
    let abi_ty: (&[u8], &[u8]) = (&[], &[I32]);
    let event_ty: (&[u8], &[u8]) = (&[I32, I32], &[I32]);
    let kv_set_ty: (&[u8], &[u8]) = (&[I32, I32, I32, I32], &[I32]);
    let get_i32_ty: (&[u8], &[u8]) = (&[I32, I32], &[I32]);

    let on_load = body(
        &[],
        &concat(&[
            &i32_const(0), // key ptr "k"
            &i32_const(1),
            &i32_const(1), // value ptr "A"
            &i32_const(1),
            &call(0), // host_kv_set
            DROP,
            &i32_const(0),
            END,
        ]),
    );
    let on_event = body(
        &[],
        &concat(&[
            &local_get(1),
            &i32_const(EVENT_FIELD_DAMAGE),
            &call(1), // host_event_get_i32
            DROP,
            &i32_const(EVENT_RESULT_ALLOW),
            END,
        ]),
    );

    module(&[
        types_sec(&[abi_ty, event_ty, kv_set_ty, get_i32_ty]),
        import_funcs_sec(&[
            ("env", IMPORT_KV_SET, 2),
            ("megu_v1", IMPORT_EVENT_GET_I32, 3),
        ]),
        func_sec(&[0, 0, 1]),
        mem_sec(1, Some(1)),
        export_sec(&[
            (EXPORT_ABI_VERSION, KIND_FUNC, 2),
            ("megu_on_load", KIND_FUNC, 3),
            (EXPORT_ON_EVENT, KIND_FUNC, 4),
        ]),
        code_sec(&[abi_body(), on_load, on_event]),
        data_sec(&[(0, 0, b"kA")]),
    ])
}

/// Writes the plugin KV key `"k"`, then spins forever inside
/// `megu_on_event` so only `fuel_per_event` can stop it.
fn kv_then_forever_mod() -> Vec<u8> {
    let abi_ty: (&[u8], &[u8]) = (&[], &[I32]);
    let event_ty: (&[u8], &[u8]) = (&[I32, I32], &[I32]);
    let kv_set_ty: (&[u8], &[u8]) = (&[I32, I32, I32, I32], &[I32]);

    let on_event = body(
        &[],
        &concat(&[
            &i32_const(0),
            &i32_const(1),
            &i32_const(1),
            &i32_const(1),
            &call(0), // host_kv_set
            DROP,
            FOREVER,
            &[0x00], // unreachable — satisfies i32 result validation
            END,
        ]),
    );

    module(&[
        types_sec(&[abi_ty, event_ty, kv_set_ty]),
        import_funcs_sec(&[("env", IMPORT_KV_SET, 2)]),
        func_sec(&[0, 1]),
        mem_sec(1, Some(1)),
        export_sec(&[
            (EXPORT_ABI_VERSION, KIND_FUNC, 1),
            (EXPORT_ON_EVENT, KIND_FUNC, 2),
        ]),
        code_sec(&[abi_body(), on_event]),
        data_sec(&[(0, 0, b"kA")]),
    ])
}

/// Every rev-3 import at work in one hook: an `i32` field read-modify-write
/// plus the entity health read/write/hurt triple.
fn field_probe_mod() -> Vec<u8> {
    let abi_ty: (&[u8], &[u8]) = (&[], &[I32]);
    let event_ty: (&[u8], &[u8]) = (&[I32, I32], &[I32]);
    let get_i32_ty: (&[u8], &[u8]) = (&[I32, I32], &[I32]);
    let set_i32_ty: (&[u8], &[u8]) = (&[I32, I32, I32], &[I32]);
    let get_health_ty: (&[u8], &[u8]) = (&[I32], &[F32]);
    let set_health_ty: (&[u8], &[u8]) = (&[I32, F32], &[I32]);
    let hurt_ty: (&[u8], &[u8]) = (&[I32, F32], &[I32]);

    // locals: 2 = count (i32), 3 = entity handle (i32), 4 = health (f32)
    let on_event = body(
        &[(2, I32), (1, F32)],
        &concat(&[
            &local_get(1),
            &i32_const(EVENT_FIELD_ITEM_COUNT),
            &call(0),
            &local_set(2),
            &local_get(1),
            &i32_const(EVENT_FIELD_ITEM_COUNT),
            &local_get(2),
            &i32_const(1),
            I32_ADD,
            &call(1), // host_event_set_i32
            DROP,
            &local_get(1),
            &i32_const(EVENT_FIELD_ENTITY_HANDLE),
            &call(0),
            &local_set(3),
            &local_get(3),
            &call(2), // host_entity_get_health
            &local_set(4),
            &local_get(3),
            &local_get(4),
            &f32_const(1.0),
            F32_ADD,
            &call(3), // host_entity_set_health
            DROP,
            &local_get(3),
            &f32_const(0.5),
            &call(4), // host_entity_hurt
            DROP,
            &i32_const(EVENT_RESULT_ALLOW),
            END,
        ]),
    );

    module(&[
        types_sec(&[
            abi_ty,
            event_ty,
            get_i32_ty,
            set_i32_ty,
            get_health_ty,
            set_health_ty,
            hurt_ty,
        ]),
        import_funcs_sec(&[
            ("megu_v1", IMPORT_EVENT_GET_I32, 2),
            ("megu_v1", IMPORT_EVENT_SET_I32, 3),
            ("megu_v1", IMPORT_ENTITY_GET_HEALTH, 4),
            ("megu_v1", IMPORT_ENTITY_SET_HEALTH, 5),
            ("megu_v1", IMPORT_ENTITY_HURT, 6),
        ]),
        func_sec(&[0, 1]),
        export_sec(&[
            (EXPORT_ABI_VERSION, KIND_FUNC, 5),
            (EXPORT_ON_EVENT, KIND_FUNC, 6),
        ]),
        code_sec(&[abi_body(), on_event]),
    ])
}

/// The same shape, but the startup write uses its own key `"j"`, so a
/// rejected candidate's staged write is observable against the live plugin's
/// committed `"k"`.
fn candidate_kv_probe_mod() -> Vec<u8> {
    let abi_ty: (&[u8], &[u8]) = (&[], &[I32]);
    let event_ty: (&[u8], &[u8]) = (&[I32, I32], &[I32]);
    let kv_set_ty: (&[u8], &[u8]) = (&[I32, I32, I32, I32], &[I32]);
    let get_i32_ty: (&[u8], &[u8]) = (&[I32, I32], &[I32]);

    let on_load = body(
        &[],
        &concat(&[
            &i32_const(0), // key ptr "j"
            &i32_const(1),
            &i32_const(1), // value ptr "B"
            &i32_const(1),
            &call(0), // host_kv_set
            DROP,
            &i32_const(0),
            END,
        ]),
    );
    let on_event = body(
        &[],
        &concat(&[
            &local_get(1),
            &i32_const(EVENT_FIELD_DAMAGE),
            &call(1), // host_event_get_i32
            DROP,
            &i32_const(EVENT_RESULT_ALLOW),
            END,
        ]),
    );

    module(&[
        types_sec(&[abi_ty, event_ty, kv_set_ty, get_i32_ty]),
        import_funcs_sec(&[
            ("env", IMPORT_KV_SET, 2),
            ("megu_v1", IMPORT_EVENT_GET_I32, 3),
        ]),
        func_sec(&[0, 0, 1]),
        mem_sec(1, Some(1)),
        export_sec(&[
            (EXPORT_ABI_VERSION, KIND_FUNC, 2),
            ("megu_on_load", KIND_FUNC, 3),
            (EXPORT_ON_EVENT, KIND_FUNC, 4),
        ]),
        code_sec(&[abi_body(), on_load, on_event]),
        data_sec(&[(0, 0, b"jB")]),
    ])
}

/// A rev-1 binary: the ABI export and nothing else.
fn rev_one_mod() -> Vec<u8> {
    let abi_ty: (&[u8], &[u8]) = (&[], &[I32]);
    module(&[
        types_sec(&[abi_ty]),
        func_sec(&[0]),
        export_sec(&[(EXPORT_ABI_VERSION, KIND_FUNC, 0)]),
        code_sec(&[abi_body()]),
    ])
}

/// A rev-2 binary: one KV import, no event symbol.
fn rev_two_mod() -> Vec<u8> {
    let abi_ty: (&[u8], &[u8]) = (&[], &[I32]);
    let kv_get_ty: (&[u8], &[u8]) = (&[I32, I32, I32, I32], &[I32]);
    module(&[
        types_sec(&[abi_ty, kv_get_ty]),
        import_funcs_sec(&[("megu_v1", IMPORT_KV_GET, 1)]),
        func_sec(&[0]),
        export_sec(&[(EXPORT_ABI_VERSION, KIND_FUNC, 1)]),
        code_sec(&[abi_body()]),
    ])
}

/// `megu_on_event` with the wrong shape: a load fault, not a later trap.
fn wrong_shaped_event_mod() -> Vec<u8> {
    let abi_ty: (&[u8], &[u8]) = (&[], &[I32]);
    let on_event_ty: (&[u8], &[u8]) = (&[I32], &[I32]);
    module(&[
        types_sec(&[abi_ty, on_event_ty]),
        func_sec(&[0, 1]),
        export_sec(&[
            (EXPORT_ABI_VERSION, KIND_FUNC, 0),
            (EXPORT_ON_EVENT, KIND_FUNC, 1),
        ]),
        code_sec(&[abi_body(), body(&[], &concat(&[&i32_const(0), END]))]),
    ])
}

fn kv_plugin_config() -> PluginConfig {
    PluginConfig {
        capabilities: CapabilitySet::NONE.granted(Capability::KvStore),
        ..PluginConfig::default()
    }
}

fn event_plugin_config() -> PluginConfig {
    PluginConfig {
        capabilities: entity_events(),
        ..PluginConfig::default()
    }
}

// ------------------------------------------------------------------- tests --

#[test]
fn lifted_damage_halving_module_rewrites_damage_through_the_event_seam() {
    let shared = Rc::new(RefCell::new(EventHost {
        damage: 5.0,
        ..EventHost::default()
    }));
    let mut module = WasmMod::from_wasm(
        &damage_halving_mod(),
        Box::new(SharedHost(Rc::clone(&shared))),
        entity_events(),
        ModConfig::default(),
    )
    .unwrap();

    assert!(module.capabilities().has(Capability::EntityEvents));
    assert!(module.has_export(EXPORT_ON_EVENT));
    // hook_id and ctx handle travel through untouched; the guest reports
    // "let the event continue".
    assert_eq!(module.on_event(11, 3), Ok(EVENT_RESULT_ALLOW));

    let host = shared.borrow();
    assert_eq!(host.reads, 1, "the hook must read the damage field once");
    assert_eq!(host.f32_writes, vec![(3, EVENT_FIELD_DAMAGE, 2.5)]);
    assert!(host.cancels.is_empty());
}

#[test]
fn lifted_cancel_hook_cancels_and_the_supervisor_aggregates_it() {
    let mut supervisor = PluginSupervisor::default();
    let mut host = EventHost::default();
    supervisor
        .load_plugin(
            "trample-guard",
            &cancel_mod(),
            event_plugin_config(),
            &mut host,
        )
        .unwrap();

    let report = supervisor.dispatch_event(&mut host, 4, 9);
    assert_eq!(report.outcomes.len(), 1);
    assert_eq!(report.outcomes[0].mod_id, "trample-guard");
    assert_eq!(report.outcomes[0].generation, 1);
    assert_eq!(report.outcomes[0].result, Ok(EVENT_RESULT_CANCEL));
    assert!(report.cancelled);
    assert_eq!(host.cancels, vec![9], "the hook cancelled ctx handle 9");
    assert_eq!(supervisor.quarantined("trample-guard"), None);
}

#[test]
fn every_rev_three_import_reaches_the_host() {
    let shared = Rc::new(RefCell::new(EventHost {
        item_count: 7,
        entity_handle: 42,
        health: 20.0,
        ..EventHost::default()
    }));
    let mut module = WasmMod::from_wasm(
        &field_probe_mod(),
        Box::new(SharedHost(Rc::clone(&shared))),
        entity_events(),
        ModConfig::default(),
    )
    .unwrap();

    assert_eq!(module.on_event(0, 1), Ok(EVENT_RESULT_ALLOW));

    let host = shared.borrow();
    assert_eq!(host.reads, 2, "one i32 field read plus the entity handle");
    assert_eq!(host.i32_writes, vec![(EVENT_FIELD_ITEM_COUNT, 8)]);
    assert_eq!(
        host.health_sets,
        vec![(42, 21.0)],
        "health is the read value plus one"
    );
    assert_eq!(host.hurts, vec![(42, 0.5)]);
}

#[test]
fn missing_entity_events_capability_fails_closed_and_rolls_back_the_candidate() {
    let mut supervisor = PluginSupervisor::default();
    let mut host = EventHost::default();
    // Loaded with the event capability: startup writes "k" = "A" and the
    // plugin is published.
    let first = supervisor
        .load_plugin(
            "plugin",
            &kv_then_event_mod(),
            PluginConfig {
                capabilities: CapabilitySet::NONE
                    .granted(Capability::KvStore)
                    .granted(Capability::EntityEvents),
                ..PluginConfig::default()
            },
            &mut host,
        )
        .unwrap();
    assert_eq!(first.contract_rev, EVENT_HOOK_CONTRACT_REV);
    assert_eq!(
        supervisor.kv_store("plugin").unwrap().get(b"k"),
        Some(b"A".as_slice())
    );

    // A candidate that declares no `entity_events` cannot even instantiate:
    // the gate is the isolated staging boundary, ahead of any guest code.
    let denied = supervisor.hot_reload_plugin(
        "plugin",
        &candidate_kv_probe_mod(),
        kv_plugin_config(),
        &mut host,
    );
    assert_eq!(
        denied,
        Err(ReloadError::Fault(ModFault::Trap(Trap::CapabilityDenied {
            capability: Capability::EntityEvents,
            import: IMPORT_EVENT_GET_I32,
        })))
    );
    // The rejected candidate staged nothing: its `"j"` write never reaches
    // the store, the live generation and its committed `"k"` survive, and
    // dispatch still serves the published plugin.
    assert_eq!(supervisor.generation("plugin"), Some(1));
    assert_eq!(supervisor.quarantined("plugin"), None);
    assert_eq!(supervisor.kv_store("plugin").unwrap().get(b"j"), None);
    assert_eq!(
        supervisor.kv_store("plugin").unwrap().get(b"k"),
        Some(b"A".as_slice())
    );
    let report = supervisor.dispatch_event(&mut host, 2, 5);
    assert_eq!(report.outcomes.len(), 1);
    assert_eq!(report.outcomes[0].result, Ok(EVENT_RESULT_ALLOW));
    assert!(!report.cancelled);

    // The non-isolated API defers the gate to call time; the trap is the
    // same CapabilityDenied and the host is never reached.
    let shared = Rc::new(RefCell::new(EventHost::default()));
    let mut module = WasmMod::from_wasm(
        &kv_then_event_mod(),
        Box::new(SharedHost(Rc::clone(&shared))),
        CapabilitySet::NONE.granted(Capability::KvStore),
        ModConfig::default(),
    )
    .unwrap();
    assert_eq!(
        module.on_event(2, 5),
        Err(ModFault::Trap(Trap::CapabilityDenied {
            capability: Capability::EntityEvents,
            import: IMPORT_EVENT_GET_I32,
        }))
    );
    assert_eq!(shared.borrow().reads, 0);
    assert!(module.quarantined().is_some());
    assert_eq!(module.on_event(2, 5), Err(ModFault::Quarantined));
}

#[test]
fn infinite_loop_in_on_event_exhausts_fuel_per_event_and_rolls_kv_back() {
    let mut supervisor = PluginSupervisor::default();
    let mut host = EventHost::default();
    supervisor
        .load_plugin(
            "plugin",
            &kv_then_forever_mod(),
            PluginConfig {
                capabilities: CapabilitySet::NONE.granted(Capability::KvStore),
                runtime: ModConfig {
                    // Only the event budget is tight; startup and ticks keep
                    // their defaults, so the trap proves `fuel_per_event`.
                    fuel_per_event: 200,
                    ..ModConfig::default()
                },
                ..PluginConfig::default()
            },
            &mut host,
        )
        .unwrap();
    assert_eq!(supervisor.kv_store("plugin").unwrap().get(b"k"), None);

    let report = supervisor.dispatch_event(&mut host, 1, 0);
    assert_eq!(report.outcomes.len(), 1);
    assert_eq!(
        report.outcomes[0].result,
        Err(ModFault::Trap(Trap::FuelExhausted))
    );
    assert!(!report.cancelled, "a trapped hook cannot cancel the event");
    // The KV write that preceded the loop is rolled back with the call.
    assert_eq!(supervisor.kv_store("plugin").unwrap().get(b"k"), None);
    assert_eq!(
        supervisor.quarantined("plugin"),
        Some(&ModFault::Trap(Trap::FuelExhausted))
    );
    // A quarantined plugin is skipped by later dispatches, not re-run.
    assert!(supervisor
        .dispatch_event(&mut host, 1, 0)
        .outcomes
        .is_empty());
}

#[test]
fn rev_one_and_rev_two_binaries_keep_their_own_contract_revision() {
    let mut supervisor = PluginSupervisor::default();
    let mut host = EventHost::default();

    assert_eq!(EVENT_HOOK_CONTRACT_REV, 3);
    assert_eq!(
        PluginConfig::default().max_contract_rev,
        EVENT_HOOK_CONTRACT_REV
    );

    let rev_one = supervisor
        .load_plugin("rev1", &rev_one_mod(), PluginConfig::default(), &mut host)
        .unwrap();
    assert_eq!(rev_one.contract_rev, 1);
    let rev_two = supervisor
        .load_plugin("rev2", &rev_two_mod(), kv_plugin_config(), &mut host)
        .unwrap();
    assert_eq!(rev_two.contract_rev, 2);
    let rev_three = supervisor
        .load_plugin(
            "rev3",
            &damage_halving_mod(),
            event_plugin_config(),
            &mut host,
        )
        .unwrap();
    assert_eq!(rev_three.contract_rev, 3);

    // The negotiated revision is a floor from the imports, never the host
    // ceiling: a rev-3 binary is rejected by a rev-2 host.
    assert_eq!(
        supervisor.load_plugin(
            "rev3-capped",
            &damage_halving_mod(),
            PluginConfig {
                max_contract_rev: 2,
                ..event_plugin_config()
            },
            &mut host
        ),
        Err(ReloadError::Fault(ModFault::Load(
            LoadError::UnsupportedContract {
                required: 3,
                supported: 2,
            }
        )))
    );
}

#[test]
fn wrong_shaped_event_export_is_a_load_fault() {
    assert_eq!(
        WasmMod::from_wasm(
            &wrong_shaped_event_mod(),
            Box::new(EventHost::default()),
            entity_events(),
            ModConfig::default(),
        )
        .err(),
        Some(ModFault::Load(LoadError::SignatureMismatch(
            "export `megu_on_event` wants [I32, I32]->[I32], got [I32]->[I32]".to_string()
        )))
    );
}
