// SPDX-License-Identifier: LGPL-3.0-or-later

//! Tier-2 zero-JVM pipeline: `.class` → static bus lifter → widened verifier →
//! `.wasm` MVP lowering → content-addressed AOT cache → `megu-wasm-mod-runtime`.
//!
//! This module is the single production orchestrator over three already landed
//! engines; it owns no verification, no lowering and no cache format of its
//! own:
//!
//! * [`extract_static_bus_subscriptions`] proves the declarative `IEventBus`
//!   subscriptions of one mod class (`@Mod` + `super();
//!   NeoForge.EVENT_BUS.register(this);` + `@SubscribeEvent (L<event>;)V`
//!   handlers).
//! * [`verify_wide_method`] statically proves each hook body against the
//!   widened fail-closed subset (reflection, process, IO, network,
//!   `invokedynamic`, allocation and locks stay rejected), and
//!   [`emit_wasm_from_verified`] lowers the proven method to a WebAssembly 1.0
//!   module.
//! * [`WasmAotCache`] stores that module under a content-addressed `MWC1`
//!   entry, so a repeat run is a **cache hit with zero verification and zero
//!   lowering**.
//!
//! # What a hook must satisfy to be dispatchable
//!
//! `megu-wasm-mod-runtime` calls a guest through one of exactly four
//! `megu_v1` exports (`wasm-mod-runtime/src/abi.rs`): `megu_on_load() -> i32`,
//! `megu_on_tick(i64) -> i32`, `megu_on_event(i32, i32) -> i32` and
//! `megu_on_block_interact(i32, i32, i32, i32) -> i32`, and it validates the
//! export's signature at instantiation (`wasm_mod.rs::expected_sig`).
//! [`MEGU_V1_ENTRIES`] carries that contract as data and [`TIER2_ABI_REV`]
//! carries the revision, so the pipeline decides *before* emitting whether the
//! module it is about to produce can be called at all.
//!
//! Two hook shapes reach a `megu_v1` entry:
//!
//! 1. A class method named exactly like an ABI export and already shaped like
//!    it (`public static int megu_on_event(int hookId, int ctx)`) is exported
//!    as-is: [`Tier2EntryTarget::Abi`].
//! 2. A lifted NeoForge handler is `(L<event>;)V`, a shape no ABI entry can
//!    spell. The lowering's **entry trampoline**
//!    ([`WasmEmitOptions::event_entry_trampoline`]) wraps it in
//!    `megu_on_event(hook_id, ctx) -> i32`, passes the host's `ctx` handle as
//!    the handler's single event parameter and returns the host's cancellation
//!    flag as the entry status: [`Tier2EntryTarget::Trampoline`]. A handler of
//!    any other shape is [`Tier2EntryTarget::Unsupported`] and escalates with
//!    both exact shapes instead of caching a module the runtime would reject.
//!
//! Every lowered hook binds the **rev-3 import contract**
//! ([`WasmImportAbi::Rev3`]): `host_event_get_i32`/`host_event_set_i32`/
//! `host_event_get_f32`/`host_event_set_f32`/`host_event_cancel` and
//! `host_entity_get_health`/`host_entity_set_health`/`host_entity_hurt`. A
//! host call the contract does not bind is a lowering failure with the exact
//! call in the escalation, never an unbound import in a module the runtime
//! rejects at load time.
//!
//! # Outcomes
//!
//! [`Tier2JarOutcome::ZeroJvmReady`] means every hook of the class compiled to
//! a dispatchable module and nothing needs the JVM.
//! [`Tier2JarOutcome::RequiresLazyJvm`] is the partial case: the hooks that did
//! compile stay in WASM and only the escalated classes may wake the lazy
//! Tier-3 JVM. A corrupt cache entry is never silently ignored — it produces a
//! [`Tier2Diagnostic::CorruptCacheEntry`], is invalidated, and the hook is
//! recompiled from the class bytes.

use std::fmt;
use std::path::PathBuf;

use crate::auto_adapter::AdaptationTier;
use crate::bytecode_subset_vm::{
    emit_wasm_from_verified, parse_class_methods, parse_method_descriptor, scan_method_opcodes,
    tier2_lowerable_opcode, tier2_supported_opcode, verify_wide_method, EmittedWasmModule,
    ParsedClassMethods, VerifiedClassPool, VerifiedMethod, VmError, WasmEmitOptions, WasmImportAbi,
    WideType,
};
use crate::tier2_arena_cache::{
    extract_static_bus_subscriptions, ArenaBudget, ArenaError, ArenaHandle, ArenaValue, CacheError,
    HookValueArena, StaticBusScanError, StaticEventSubscription, StaticSubscriptionReport,
    WasmAotCache, WasmAotCacheKey,
};

/// ABI revision every module this pipeline emits is keyed by.
///
/// Owner: `megu-wasm-mod-runtime`'s `EVENT_HOOK_CONTRACT_REV` (contract rev 3
/// adds `megu_on_event` plus the `host_event_*`/`host_entity_*` imports). The
/// AOT cache keys on it, so a revision bump lands on fresh entries instead of
/// re-using an incompatible module.
pub const TIER2_ABI_REV: u32 = 3;

/// Import module the lowered module's host calls bind to
/// (`megu-wasm-mod-runtime`'s `IMPORT_MODULES = ["env", "megu_v1"]`).
pub const TIER2_IMPORT_MODULE: &str = "megu_v1";

/// Default total disk budget for one compiler's AOT cache (64 MiB).
pub const DEFAULT_AOT_CACHE_BYTES: u64 = 64 * 1024 * 1024;

/// One WebAssembly MVP value type, spelled the way
/// `megu-wasm-mod-runtime`'s `ValType` (`wasm-mod-runtime/src/module.rs`)
/// spells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier2AbiValue {
    /// `0x7F`.
    I32,
    /// `0x7E`.
    I64,
    /// `0x7D`.
    F32,
    /// `0x7C`.
    F64,
}

impl Tier2AbiValue {
    /// The MVP type byte.
    pub fn byte(self) -> u8 {
        match self {
            Self::I32 => 0x7F,
            Self::I64 => 0x7E,
            Self::F32 => 0x7D,
            Self::F64 => 0x7C,
        }
    }

    /// Operator-facing name (`i32`, ...).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::F32 => "f32",
            Self::F64 => "f64",
        }
    }

    /// The WASM shape of one JVM value kind.
    ///
    /// Owner of the mapping: [`emit_wasm_from_verified`]'s type section, which
    /// spells the lowered method's signature straight from its JVM descriptor
    /// (`WasmKind::of`): category-1 integers and every reference handle travel
    /// as `i32`, `long` as `i64`, `float` as `f32`, `double` as `f64`. The
    /// end-to-end tests pin this derivation against the real runtime, which is
    /// the authority that accepts or rejects an export.
    pub fn of_wide(ty: WideType) -> Self {
        match ty {
            WideType::Int | WideType::Ref | WideType::Str => Self::I32,
            WideType::Long => Self::I64,
            WideType::Float => Self::F32,
            WideType::Double => Self::F64,
        }
    }
}

/// One `megu_v1` entry point the runtime can call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tier2AbiEntry {
    /// Guest export name (`megu_on_event`, ...).
    pub export_name: &'static str,
    /// Export parameters, left to right.
    pub params: &'static [Tier2AbiValue],
    /// Export result; `None` for a void export (none of the v1 entries).
    pub result: Option<Tier2AbiValue>,
}

impl Tier2AbiEntry {
    /// `(i32, i32) -> i32` — the shape a diagnostic reports.
    pub fn shape(&self) -> String {
        describe_shape(self.params, self.result)
    }

    /// Whether a JVM method descriptor lowers to exactly this export shape.
    ///
    /// The lowering derives the export signature from the descriptor, so this
    /// is the whole dispatchability predicate: `true` here means the module
    /// [`emit_wasm_from_verified`] produces will pass the runtime's
    /// instantiation-time signature check for this export.
    pub fn accepts_descriptor(&self, descriptor: &str) -> bool {
        match descriptor_shape(descriptor) {
            Some((params, result)) => params.as_slice() == self.params && result == self.result,
            None => false,
        }
    }
}

/// `(params) -> result` in WASM spelling, for diagnostics.
fn describe_shape(params: &[Tier2AbiValue], result: Option<Tier2AbiValue>) -> String {
    let mut out = String::from("(");
    for (index, param) in params.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(param.as_str());
    }
    out.push(')');
    match result {
        Some(result) => {
            out.push_str(" -> ");
            out.push_str(result.as_str());
        }
        None => out.push_str(" -> ()"),
    }
    out
}

/// The WASM shape one JVM method descriptor lowers to.
fn descriptor_shape(descriptor: &str) -> Option<(Vec<Tier2AbiValue>, Option<Tier2AbiValue>)> {
    let parsed = parse_method_descriptor(descriptor)?;
    Some((
        parsed
            .params
            .iter()
            .copied()
            .map(Tier2AbiValue::of_wide)
            .collect(),
        parsed.result.map(Tier2AbiValue::of_wide),
    ))
}

/// The `megu_on_event` entry: the one a lifted `@SubscribeEvent` handler serves.
///
/// Owner: `wasm-mod-runtime/src/abi.rs` (`EXPORT_ON_EVENT`), validated by
/// `wasm_mod.rs::expected_sig`. `mod-adapter-core` cannot import that constant
/// (the runtime is a dev-dependency), so the row lives here once, with this
/// provenance, and `tests/tier2_zero_jvm_e2e_tests.rs` cross-checks it against
/// the real constant and against a module the runtime actually loads.
///
/// A lifted handler's descriptor (`(L<event>;)V`) never spells this shape;
/// `emit_wasm_from_verified`'s entry trampoline provides it, so the row is also
/// the trampoline's export contract (`Tier2EntryTarget::Trampoline`).
pub const MEGU_ON_EVENT_ENTRY: Tier2AbiEntry = Tier2AbiEntry {
    export_name: "megu_on_event",
    params: &[Tier2AbiValue::I32, Tier2AbiValue::I32],
    result: Some(Tier2AbiValue::I32),
};

/// The four `megu_v1` guest exports.
///
/// Owner: `wasm-mod-runtime/src/abi.rs` (`EXPORT_ON_LOAD`, `EXPORT_ON_TICK`,
/// `EXPORT_ON_EVENT`, `EXPORT_ON_BLOCK_INTERACT`) and `wasm_mod.rs::expected_sig`,
/// which is the authority that rejects a wrongly-shaped export at load time.
pub const MEGU_V1_ENTRIES: &[Tier2AbiEntry] = &[
    Tier2AbiEntry {
        export_name: "megu_on_load",
        params: &[],
        result: Some(Tier2AbiValue::I32),
    },
    Tier2AbiEntry {
        export_name: "megu_on_tick",
        params: &[Tier2AbiValue::I64],
        result: Some(Tier2AbiValue::I32),
    },
    MEGU_ON_EVENT_ENTRY,
    Tier2AbiEntry {
        export_name: "megu_on_block_interact",
        params: &[
            Tier2AbiValue::I32,
            Tier2AbiValue::I32,
            Tier2AbiValue::I32,
            Tier2AbiValue::I32,
        ],
        result: Some(Tier2AbiValue::I32),
    },
];

/// The ABI entry exported as `export_name`.
pub fn abi_entry(export_name: &str) -> Option<&'static Tier2AbiEntry> {
    MEGU_V1_ENTRIES
        .iter()
        .find(|entry| entry.export_name == export_name)
}

/// The entry a class method declares: the method must be *named* exactly like
/// the export and already have its shape.
///
/// Both halves are required so an ordinary helper that happens to take two
/// `int`s is never mistaken for the mod's event entry.
pub fn abi_entry_for_method(
    method_name: &str,
    descriptor: &str,
) -> Option<&'static Tier2AbiEntry> {
    MEGU_V1_ENTRIES
        .iter()
        .find(|entry| entry.export_name == method_name && entry.accepts_descriptor(descriptor))
}

/// What a hook's module exports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier2EntryTarget {
    /// The hook's JVM shape already is an ABI entry; the lowered module can be
    /// called by `megu-wasm-mod-runtime` as-is.
    Abi(&'static Tier2AbiEntry),
    /// A lifted `(L<event>;)V` handler bridged by the lowering's entry
    /// trampoline: the module exports the ABI entry shape and the handler
    /// becomes its private worker.
    Trampoline(&'static Tier2AbiEntry),
    /// A lifted handler whose descriptor the trampoline cannot bridge
    /// (anything but one reference parameter and a `void` result). Recorded
    /// with the entry it needs so the escalation names both shapes.
    Unsupported {
        /// The entry the hook would have to provide.
        required: &'static Tier2AbiEntry,
    },
}

impl Tier2EntryTarget {
    /// The ABI entry this hook is bound to (either way).
    pub fn entry(&self) -> &'static Tier2AbiEntry {
        match self {
            Self::Abi(entry) | Self::Trampoline(entry) => entry,
            Self::Unsupported { required } => required,
        }
    }

    /// `true` when the lowered module is dispatchable through the runtime —
    /// either the descriptor already spells the entry shape or the emitter's
    /// entry trampoline provides it.
    pub fn is_dispatchable(&self) -> bool {
        !matches!(self, Self::Unsupported { .. })
    }

    /// `true` when the module needs the emitter's entry trampoline.
    pub fn needs_trampoline(&self) -> bool {
        matches!(self, Self::Trampoline(_))
    }
}

/// One method the pipeline compiles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tier2HookTarget {
    /// The lifted `@SubscribeEvent` subscription this target serves, when the
    /// hook came from the static bus lifter. `None` for an ABI entry the class
    /// declares itself.
    pub subscription: Option<StaticEventSubscription>,
    /// Dot-separated binary class name.
    pub class_name: String,
    /// Handler / entry method name.
    pub method_name: String,
    /// JVM method descriptor.
    pub method_descriptor: String,
    /// ABI entry this hook exports, or the one it cannot express.
    pub entry: Tier2EntryTarget,
}

impl Tier2HookTarget {
    /// The handler identity an escalation names.
    fn escalation_handler(&self) -> EscalationHandler {
        EscalationHandler {
            class_name: self.class_name.clone(),
            method_name: self.method_name.clone(),
            method_descriptor: self.method_descriptor.clone(),
        }
    }
}

/// The statically derived plan for one mod class: what to compile, and what is
/// already known to need Tier 3.
#[derive(Clone, Debug)]
pub struct Tier2CompilationPlan {
    class_name: String,
    class_internal_name: String,
    subscription_report: Option<StaticSubscriptionReport>,
    hooks: Vec<Tier2HookTarget>,
    escalations: Vec<Tier3EscalationReason>,
}

impl Tier2CompilationPlan {
    /// Read one `.class` and derive its Tier-2 plan.
    ///
    /// The only hard failure is bytes that are not a JVM class file
    /// ([`Tier2PipelineError`]). Everything else is an explicit
    /// [`Tier3EscalationReason`], never a silent skip: a subscription scan that
    /// cannot read the class (the declared ABI entries still compile), an
    /// impure constructor, a malformed `@SubscribeEvent`, or a handler shape no
    /// ABI entry can express.
    pub fn from_class_bytes(class_bytes: &[u8]) -> Result<Self, Tier2PipelineError> {
        let class = parse_class_methods(class_bytes).map_err(Tier2PipelineError::ClassParse)?;
        let mut escalations = Vec::new();
        // A class the bus scanner cannot read is *not* a hard failure: the ABI
        // entries it declares are still statically readable, so they compile
        // and only the (unknown) subscriptions escalate.
        let report = match extract_static_bus_subscriptions(class_bytes) {
            Ok(report) => Some(report),
            Err(error) => {
                escalations.push(Tier3EscalationReason::SubscriptionScan { error });
                None
            }
        };
        let class_name = match &report {
            Some(report) => report.class_name.clone(),
            None => class.class_name.replace('/', "."),
        };

        if let Some(report) = &report {
            if !report.non_trivial_constructor_reasons.is_empty() {
                escalations.push(Tier3EscalationReason::NonTrivialConstructor {
                    class_name: class_name.clone(),
                    reasons: report.non_trivial_constructor_reasons.clone(),
                });
            }
            for detail in &report.non_conforming_subscribe_methods {
                escalations.push(Tier3EscalationReason::NonConformingSubscribeMethod {
                    class_name: class_name.clone(),
                    detail: detail.clone(),
                });
            }
        }

        let mut hooks = Vec::new();
        for subscription in report.iter().flat_map(|report| &report.subscriptions) {
            hooks.push(hook_for_subscription(subscription));
        }
        // ABI entries the class declares itself (`public static int
        // megu_on_event(int, int)`): the surface a Megu-native mod exports.
        for method in &class.methods {
            let Some(entry) = abi_entry_for_method(&method.name, &method.descriptor) else {
                continue;
            };
            if hooks.iter().any(|hook| {
                hook.method_name == method.name && hook.method_descriptor == method.descriptor
            }) {
                continue;
            }
            hooks.push(Tier2HookTarget {
                subscription: None,
                class_name: class_name.clone(),
                method_name: method.name.clone(),
                method_descriptor: method.descriptor.clone(),
                entry: Tier2EntryTarget::Abi(entry),
            });
        }

        Ok(Self {
            class_name,
            class_internal_name: class.class_name.clone(),
            subscription_report: report,
            hooks,
            escalations,
        })
    }

    /// Dot-separated binary class name.
    pub fn class_name(&self) -> &str {
        &self.class_name
    }

    /// Internal (slash-separated) name from `this_class`.
    pub fn class_internal_name(&self) -> &str {
        &self.class_internal_name
    }

    /// The declarative bus-subscription scan this plan was derived from;
    /// `None` when the scan itself failed (recorded as an escalation).
    pub fn subscription_report(&self) -> Option<&StaticSubscriptionReport> {
        self.subscription_report.as_ref()
    }

    /// Every method the pipeline will compile, in declaration order.
    pub fn hooks(&self) -> &[Tier2HookTarget] {
        &self.hooks
    }

    /// Escalations already known from the static scan alone.
    pub fn escalations(&self) -> &[Tier3EscalationReason] {
        &self.escalations
    }
}

/// Bind one lifted `@SubscribeEvent` handler to the entry it must serve.
///
/// A `(L<event>;)V` handler never spells `megu_on_event(i32, i32) -> i32`, so
/// it is bridged by the lowering's entry trampoline; any other shape escalates
/// with both exact shapes.
fn hook_for_subscription(subscription: &StaticEventSubscription) -> Tier2HookTarget {
    let event = &MEGU_ON_EVENT_ENTRY;
    let entry = if event.accepts_descriptor(&subscription.method_descriptor) {
        Tier2EntryTarget::Abi(event)
    } else if trampoline_can_bridge(&subscription.method_descriptor) {
        Tier2EntryTarget::Trampoline(event)
    } else {
        Tier2EntryTarget::Unsupported { required: event }
    };
    Tier2HookTarget {
        subscription: Some(subscription.clone()),
        class_name: subscription.owner_class.clone(),
        method_name: subscription.method_name.clone(),
        method_descriptor: subscription.method_descriptor.clone(),
        entry,
    }
}

/// Whether the entry trampoline can bind a handler with this descriptor: one
/// reference parameter (the event) and no result, i.e. exactly the
/// `(L<event>;)V` shape the static bus lifter proves.
fn trampoline_can_bridge(descriptor: &str) -> bool {
    match parse_method_descriptor(descriptor) {
        Some(parsed) => {
            parsed.params.len() == 1
                && matches!(parsed.params[0], WideType::Ref)
                && parsed.result.is_none()
        }
        None => false,
    }
}

/// One hook that compiled to a dispatchable WASM module or a statically
/// verified bounded Tier-2 bytecode VM hook.
#[derive(Clone, Debug)]
pub struct Tier2CompiledHook {
    /// The lifted subscription this hook serves; `None` for a declared ABI
    /// entry.
    pub subscription: Option<StaticEventSubscription>,
    /// Dot-separated binary class name.
    pub class_name: String,
    /// Handler / entry method name.
    pub method_name: String,
    /// JVM method descriptor.
    pub method_descriptor: String,
    /// Guest export the module provides.
    pub export_name: String,
    /// The complete WebAssembly 1.0 module (empty when `verified_vm` is `Some`).
    pub wasm_bytes: Vec<u8>,
    /// Host imports the module requires, in import order.
    pub required_imports: Vec<String>,
    /// `true` when the module came from the AOT cache (no verification, no
    /// lowering on this run).
    pub cache_hit: bool,
    /// Verified bytecode method when this hook runs on the bounded zero-JVM
    /// Tier-2 VM interpreter (used for widened Tier-2 constructs such as
    /// `checkcast`, `instanceof`, allowlisted `invokedynamic`, `Object.<init>`,
    /// pure JDK intrinsics, arena objects/arrays, or mod fields).
    pub verified_vm: Option<VerifiedMethod>,
    /// `true` when the JVM method is an instance method (`slot 0 == this`).
    pub instance_method: bool,
}

impl Tier2CompiledHook {
    /// `true` when this hook runs through the bounded zero-JVM Tier-2 VM
    /// interpreter instead of a lowered WASM module.
    pub fn is_vm_interpreted(&self) -> bool {
        self.verified_vm.is_some()
    }
}

impl PartialEq for Tier2CompiledHook {
    fn eq(&self, other: &Self) -> bool {
        self.subscription == other.subscription
            && self.class_name == other.class_name
            && self.method_name == other.method_name
            && self.method_descriptor == other.method_descriptor
            && self.export_name == other.export_name
            && self.wasm_bytes == other.wasm_bytes
            && self.required_imports == other.required_imports
            && self.cache_hit == other.cache_hit
            && self.instance_method == other.instance_method
            && self.verified_vm.as_ref().map(|v| {
                (
                    v.class_name.as_str(),
                    v.name.as_str(),
                    v.descriptor.as_str(),
                    v.code_length,
                    v.instruction_count(),
                )
            }) == other.verified_vm.as_ref().map(|v| {
                (
                    v.class_name.as_str(),
                    v.name.as_str(),
                    v.descriptor.as_str(),
                    v.code_length,
                    v.instruction_count(),
                )
            })
    }
}

impl Eq for Tier2CompiledHook {}

/// The handler identity an escalation names: the binary class, the method and
/// its JVM descriptor.
///
/// [`Tier3EscalationReason`] is returned by value from the compile path, so the
/// identity is one shared field instead of three `String`s repeated in every
/// handler-shaped variant, and the bytecode-sized payloads are boxed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EscalationHandler {
    /// Dot-separated binary class name.
    pub class_name: String,
    /// Handler method name.
    pub method_name: String,
    /// JVM method descriptor.
    pub method_descriptor: String,
}

/// The ABI entry shape a hook had to serve versus the shape its descriptor
/// actually lowers to; boxed inside [`Tier3EscalationReason`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbiShapeMismatch {
    /// Export the hook must provide.
    pub required_export: &'static str,
    /// Shape that export requires (`(i32, i32) -> i32`).
    pub required_shape: String,
    /// Shape the descriptor actually lowers to (`(i32) -> ()`).
    pub lowered_shape: String,
}

/// Why one hook (or one whole class) must wake the lazy Tier-3 JVM.
#[derive(Clone, Debug, PartialEq)]
pub enum Tier3EscalationReason {
    /// The class carries no readable declarative bus registration, so its
    /// `@SubscribeEvent` handlers could not be enumerated.
    SubscriptionScan {
        /// The exact scan error.
        error: StaticBusScanError,
    },
    /// The `@Mod` constructor does more than register the bus, so a JVM is
    /// needed for its side effects.
    NonTrivialConstructor {
        /// Dot-separated binary class name.
        class_name: String,
        /// Exact reasons recorded by the static extractor.
        reasons: Vec<String>,
    },
    /// A `@SubscribeEvent` method is not a `(L<event>;)V` handler.
    NonConformingSubscribeMethod {
        /// Dot-separated binary class name.
        class_name: String,
        /// The extractor's exact description.
        detail: String,
    },
    /// The handler body is outside the statically proven subset.
    HandlerVerificationFailed {
        /// The handler the verifier rejected.
        handler: EscalationHandler,
        /// The verifier's exact rejection.
        error: Box<VmError>,
    },
    /// The verified handler cannot be lowered exactly (string constants,
    /// mod-owned field access, `pop2`/`dup2`, `drem`).
    WasmLoweringFailed {
        /// The handler the lowering rejected.
        handler: EscalationHandler,
        /// The lowering's exact rejection.
        error: Box<VmError>,
    },
    /// The handler's JVM shape cannot express the ABI entry it would have to
    /// serve, so the runtime would reject the module at load time.
    AbiEntryShapeUnsupported {
        /// The handler whose shape does not match.
        handler: EscalationHandler,
        /// The entry's required shape versus the lowered shape.
        shapes: Box<AbiShapeMismatch>,
    },
    /// The AOT cache refused to read or write the hook's entry.
    CacheFailure {
        /// Dot-separated binary class name.
        class_name: String,
        /// Handler method name.
        method_name: String,
        /// The cache's exact error.
        error: CacheError,
    },
    /// The hook's bytecode contains an opcode outside the shared Tier-2
    /// table ([`crate::bytecode_subset_vm::TIER2_SUPPORTED_OPCODES`]), or one
    /// the WebAssembly lowering cannot express
    /// ([`crate::bytecode_subset_vm::TIER2_NO_WASM_LOWERING_OPCODES`]).
    ///
    /// This is the pre-flight half of audit P0-6: the same opcode predicate
    /// the classifier reads decides here, so a hook is escalated with its exact
    /// opcode and offset instead of failing at run time.
    UnsupportedOpcode {
        /// Dot-separated binary class name.
        class_name: String,
        /// Handler method name.
        method_name: String,
        /// JVM method descriptor.
        method_descriptor: String,
        /// Byte offset of the offending instruction.
        offset: usize,
        /// The opcode byte.
        opcode: u8,
        /// `true` when the opcode is decodable but has no WASM lowering yet.
        decoded_but_not_lowered: bool,
    },
}

impl Tier3EscalationReason {
    /// Stable operator-facing code for telemetry.
    pub fn code(&self) -> &'static str {
        match self {
            Self::SubscriptionScan { .. } => "subscription_scan",
            Self::NonTrivialConstructor { .. } => "non_trivial_constructor",
            Self::NonConformingSubscribeMethod { .. } => "non_conforming_subscribe_method",
            Self::HandlerVerificationFailed { .. } => "handler_verification_failed",
            Self::WasmLoweringFailed { .. } => "wasm_lowering_failed",
            Self::AbiEntryShapeUnsupported { .. } => "abi_entry_shape_unsupported",
            Self::CacheFailure { .. } => "cache_failure",
            Self::UnsupportedOpcode { .. } => "unsupported_opcode",
        }
    }

    /// The class this escalation belongs to (`""` when the class itself could
    /// not be read).
    pub fn class_name(&self) -> &str {
        match self {
            Self::NonTrivialConstructor { class_name, .. }
            | Self::NonConformingSubscribeMethod { class_name, .. }
            | Self::CacheFailure { class_name, .. }
            | Self::UnsupportedOpcode { class_name, .. } => class_name.as_str(),
            Self::HandlerVerificationFailed { handler, .. }
            | Self::WasmLoweringFailed { handler, .. }
            | Self::AbiEntryShapeUnsupported { handler, .. } => handler.class_name.as_str(),
            Self::SubscriptionScan { .. } => "",
        }
    }
}

impl fmt::Display for Tier3EscalationReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SubscriptionScan { error } => {
                write!(f, "static bus scan failed: {error}")
            }
            Self::NonTrivialConstructor {
                class_name,
                reasons,
            } => write!(
                f,
                "{class_name}: constructor needs the JVM ({})",
                reasons.join("; ")
            ),
            Self::NonConformingSubscribeMethod { class_name, detail } => {
                write!(f, "{class_name}: {detail}")
            }
            Self::HandlerVerificationFailed { handler, error } => write!(
                f,
                "{}.{}{} failed static verification: {error}",
                handler.class_name, handler.method_name, handler.method_descriptor
            ),
            Self::WasmLoweringFailed { handler, error } => write!(
                f,
                "{}.{}{} cannot be lowered: {error}",
                handler.class_name, handler.method_name, handler.method_descriptor
            ),
            Self::AbiEntryShapeUnsupported { handler, shapes } => write!(
                f,
                "{}.{}{} lowers to {}, but {} requires {}",
                handler.class_name,
                handler.method_name,
                handler.method_descriptor,
                shapes.lowered_shape,
                shapes.required_export,
                shapes.required_shape
            ),
            Self::CacheFailure {
                class_name,
                method_name,
                error,
            } => write!(f, "{class_name}.{method_name}: AOT cache failure: {error}"),
            Self::UnsupportedOpcode {
                class_name,
                method_name,
                offset,
                opcode,
                decoded_but_not_lowered,
                ..
            } => {
                if *decoded_but_not_lowered {
                    write!(
                        f,
                        "{class_name}.{method_name}: opcode 0x{opcode:02X} at offset {offset} is decoded but has no WebAssembly lowering"
                    )
                } else {
                    write!(
                        f,
                        "{class_name}.{method_name}: opcode 0x{opcode:02X} at offset {offset} is outside the Tier-2 subset"
                    )
                }
            }
        }
    }
}

/// One observable, non-fatal pipeline event.
///
/// These are the pipeline's log surface: a corrupt cache entry, an invalidation
/// that did not remove the file, or a module that could not be stored is
/// reported here instead of being swallowed, and the compile still returns the
/// hook it managed to produce.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tier2Diagnostic {
    /// The cache entry for this hook was present but unreadable.
    CorruptCacheEntry {
        /// Dot-separated binary class name.
        class_name: String,
        /// Handler method name.
        method_name: String,
        /// The entry path that failed validation.
        path: PathBuf,
    },
    /// The corrupt entry was removed and the hook recompiled.
    CorruptCacheEntryInvalidated {
        /// The entry path that was removed.
        path: PathBuf,
    },
    /// Removing the corrupt entry failed; the recompile still proceeded.
    CorruptCacheEntryInvalidationFailed {
        /// The entry path that could not be removed.
        path: PathBuf,
        /// The cache's exact error.
        error: CacheError,
    },
    /// The module was produced but could not be stored in the AOT cache.
    CacheWriteFailed {
        /// Dot-separated binary class name.
        class_name: String,
        /// Handler method name.
        method_name: String,
        /// The cache's exact error.
        error: CacheError,
    },
}

impl fmt::Display for Tier2Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CorruptCacheEntry {
                class_name,
                method_name,
                path,
            } => write!(
                f,
                "{class_name}.{method_name}: corrupt AOT cache entry {} \
                 (invalidating and recompiling)",
                path.display()
            ),
            Self::CorruptCacheEntryInvalidated { path } => {
                write!(f, "removed corrupt AOT cache entry {}", path.display())
            }
            Self::CorruptCacheEntryInvalidationFailed { path, error } => write!(
                f,
                "could not remove corrupt AOT cache entry {}: {error}",
                path.display()
            ),
            Self::CacheWriteFailed {
                class_name,
                method_name,
                error,
            } => write!(f, "{class_name}.{method_name}: module not cached: {error}"),
        }
    }
}

// ---------------------------------------------------------------------------
// Canonical tier vocabulary (audit P1-8)
// ---------------------------------------------------------------------------

/// The three execution tiers, spelled once for the whole stack.
///
/// Two vocabularies described the same decision and did not line up:
/// `tools/mod_tier_classifier.py` names the WASM tier `tier2_zero_jvm_wasm`,
/// while [`AdaptationTier::Tier2LiftedShim`] uses "Tier 2" for the *JVM shim*
/// tier, and [`Tier2CompileReport::is_zero_jvm_ready`] said it a third way.
/// This enum is the one name set; both neighbours convert into it
/// ([`Self::from_adaptation_tier`], [`Self::from_python_tier`]) so a reader can
/// always tell which "Tier 2" is meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ModExecutionTier {
    /// Data/resource only, or client-only: native, no JVM, no WASM guest.
    Tier1DataDriven,
    /// Runs as a lowered WebAssembly module: `.class` → verified subset →
    /// `.wasm` → `megu-wasm-mod-runtime`. Zero JVM by construction.
    Tier2ZeroJvmWasm,
    /// Needs the on-demand minimal JVM (reflection, IO, `invokedynamic`,
    /// unmapped symbols, exception handlers, arbitrary allocation).
    Tier3MinimalJvm,
}

impl ModExecutionTier {
    /// Canonical spelling: the Python classifier's `tier*` values
    /// (`tools/mod_tier_classifier.py:TIER1_DATA_DRIVEN` and friends).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tier1DataDriven => "tier1_data_driven",
            Self::Tier2ZeroJvmWasm => "tier2_zero_jvm_wasm",
            Self::Tier3MinimalJvm => "tier3_minimal_jvm",
        }
    }

    /// Ordinal rank (1/2/3), matching `TIER_RANK` in the classifier report.
    pub fn rank(self) -> u8 {
        match self {
            Self::Tier1DataDriven => 1,
            Self::Tier2ZeroJvmWasm => 2,
            Self::Tier3MinimalJvm => 3,
        }
    }

    /// Parse both spellings the stack actually uses: the canonical
    /// `tier*_...` constants of `tools/mod_tier_classifier.py` and the short
    /// `tier1`/`tier2`/`tier3` keys of its `TIER_VOCABULARY`.
    pub fn from_python_tier(name: &str) -> Option<Self> {
        Some(match name {
            "tier1" | "tier1_data_driven" => Self::Tier1DataDriven,
            "tier2" | "tier2_zero_jvm_wasm" => Self::Tier2ZeroJvmWasm,
            "tier3" | "tier3_minimal_jvm" => Self::Tier3MinimalJvm,
            _ => return None,
        })
    }

    /// The `tier` value one JAR carries in the classifier report
    /// (`tools/mod_tier_classifier.py` `jar_tier`).
    pub fn python_report_tier(self) -> &'static str {
        self.as_str()
    }

    /// The `AdaptationTier` this pipeline's verdict becomes.
    ///
    /// The mapping is the one the audit found missing:
    /// [`AdaptationTier::Tier2LiftedShim`] is the **JVM shim** tier, so it maps
    /// to [`Self::Tier3MinimalJvm`] — not to the WASM tier, which is what
    /// [`Self::Tier2ZeroJvmWasm`] names and what
    /// [`Tier2CompileReport::is_zero_jvm_ready`] reports.
    pub fn to_adaptation_tier(self) -> AdaptationTier {
        match self {
            Self::Tier1DataDriven => AdaptationTier::NativeBundle,
            Self::Tier2ZeroJvmWasm => AdaptationTier::NativeBundle,
            Self::Tier3MinimalJvm => AdaptationTier::Tier3FallbackRequired,
        }
    }

    /// The tier an `AdaptationTier` verdict belongs to.
    ///
    /// [`AdaptationTier::Tier2LiftedShim`] is documented in `auto_adapter` as
    /// "the mod runs on the bounded JVM shim", so it is a JVM tier here; the
    /// WASM tier is only ever reached through
    /// [`Tier2CompileReport::execution_tier`].
    pub fn from_adaptation_tier(tier: AdaptationTier) -> Self {
        match tier {
            AdaptationTier::AutoSkipped | AdaptationTier::NativeBundle => Self::Tier1DataDriven,
            AdaptationTier::Tier2LiftedShim => Self::Tier3MinimalJvm,
            AdaptationTier::Tier3FallbackRequired => Self::Tier3MinimalJvm,
        }
    }
}

impl std::fmt::Display for ModExecutionTier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The Tier-2 verdict for one mod class.
#[derive(Clone, Debug, PartialEq)]
pub enum Tier2JarOutcome {
    /// Every hook this class declares compiled to a dispatchable module.
    ZeroJvmReady {
        /// Every compiled hook.
        hooks: Vec<Tier2CompiledHook>,
        /// Arena budget the hooks run under.
        arena_budget: ArenaBudget,
    },
    /// Partial lifting: the compiled hooks still run in WASM, and only the
    /// escalated classes may wake the lazy Tier-3 JVM.
    RequiresLazyJvm {
        /// Hooks that compiled and stay in WASM.
        lifted_hooks: Vec<Tier2CompiledHook>,
        /// Exactly why the rest needs a JVM.
        escalations: Vec<Tier3EscalationReason>,
    },
}

impl Tier2JarOutcome {
    /// Every hook that compiled, in plan order.
    pub fn hooks(&self) -> &[Tier2CompiledHook] {
        match self {
            Self::ZeroJvmReady { hooks, .. } => hooks,
            Self::RequiresLazyJvm { lifted_hooks, .. } => lifted_hooks,
        }
    }

    /// Escalations; empty for [`Tier2JarOutcome::ZeroJvmReady`].
    pub fn escalations(&self) -> &[Tier3EscalationReason] {
        match self {
            Self::ZeroJvmReady { .. } => &[],
            Self::RequiresLazyJvm { escalations, .. } => escalations,
        }
    }

    /// `true` when nothing in this class needs the JVM.
    pub fn is_zero_jvm_ready(&self) -> bool {
        matches!(self, Self::ZeroJvmReady { .. })
    }
}

/// One compile of one class.
#[derive(Clone, Debug)]
pub struct Tier2CompileReport {
    /// Dot-separated binary class name.
    pub class_name: String,
    /// The verdict.
    pub outcome: Tier2JarOutcome,
    /// Observable, non-fatal events (corrupt entries, failed cache writes).
    pub diagnostics: Vec<Tier2Diagnostic>,
}

impl Tier2CompileReport {
    /// `true` when the class needs no JVM.
    ///
    /// The verdict is the one [`Tier2JarOutcome`] already carries, and every
    /// escalation that removes it came from the shared opcode predicate
    /// ([`tier2_supported_opcode`]/[`tier2_lowerable_opcode`]) or the
    /// verifier/lowering gates downstream of it — there is no second opcode
    /// list anywhere in the pipeline.
    pub fn is_zero_jvm_ready(&self) -> bool {
        self.outcome.is_zero_jvm_ready()
    }

    /// The canonical tier this class' verdict belongs to.
    pub fn execution_tier(&self) -> ModExecutionTier {
        match &self.outcome {
            Tier2JarOutcome::ZeroJvmReady { .. } => ModExecutionTier::Tier2ZeroJvmWasm,
            Tier2JarOutcome::RequiresLazyJvm { .. } => ModExecutionTier::Tier3MinimalJvm,
        }
    }

    /// `true` when one escalation was the opcode gate, with its exact opcode.
    pub fn unsupported_opcode(&self) -> Option<u8> {
        self.escalations().iter().find_map(|reason| match reason {
            Tier3EscalationReason::UnsupportedOpcode { opcode, .. } => Some(*opcode),
            _ => None,
        })
    }

    /// Every compiled hook.
    pub fn hooks(&self) -> &[Tier2CompiledHook] {
        self.outcome.hooks()
    }

    /// Every escalation.
    pub fn escalations(&self) -> &[Tier3EscalationReason] {
        self.outcome.escalations()
    }
}

/// Hard pipeline failure: the class bytes are not a readable JVM class file,
/// so there is not even a class name to report. Every failure *inside* a
/// readable class is a [`Tier3EscalationReason`] instead.
#[derive(Clone, Debug, PartialEq)]
pub enum Tier2PipelineError {
    /// The bytes are not a readable JVM class file.
    ClassParse(VmError),
}

impl fmt::Display for Tier2PipelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClassParse(error) => write!(f, "cannot parse class file: {error}"),
        }
    }
}

impl std::error::Error for Tier2PipelineError {}

impl From<VmError> for Tier2PipelineError {
    fn from(error: VmError) -> Self {
        Self::ClassParse(error)
    }
}

/// One class to compile.
#[derive(Clone, Copy, Debug)]
pub struct Tier2CompileRequest<'a> {
    /// Raw `.class` bytes.
    pub class_bytes: &'a [u8],
    /// SHA-256 of the source JAR (or of the whole mod artifact). Part of the
    /// AOT cache identity, so a rebuilt JAR never re-uses a stale module.
    pub jar_sha256: [u8; 32],
}

/// The single production Tier-2 orchestrator.
///
/// The compiler owns one [`WasmAotCache`] and is stateless per compile, so a
/// caller can reuse it across every class of a mods directory (and across
/// runs) and get the WebVM/Wizer-style cache hit on the second pass.
pub struct Tier2ModCompiler {
    cache: WasmAotCache,
    arena_budget: ArenaBudget,
    allow_vm_interpreter: bool,
}

impl Tier2ModCompiler {
    /// A compiler over `cache` with the hard arena budget.
    pub fn new(cache: WasmAotCache) -> Self {
        Self {
            cache,
            arena_budget: ArenaBudget::HARD,
            allow_vm_interpreter: false,
        }
    }

    /// A compiler whose AOT cache lives at `dir` under
    /// [`DEFAULT_AOT_CACHE_BYTES`].
    pub fn open(dir: impl AsRef<std::path::Path>) -> Result<Self, CacheError> {
        Ok(Self::new(WasmAotCache::open(dir, DEFAULT_AOT_CACHE_BYTES)?))
    }

    /// Override the arena budget the compiled hooks run under (clamped to
    /// [`ArenaBudget::HARD`]).
    pub fn with_arena_budget(mut self, budget: ArenaBudget) -> Self {
        self.arena_budget = budget.clamped();
        self
    }

    /// Enable the bounded zero-JVM Tier-2 bytecode VM backend for hooks that
    /// pass [`verify_wide_method`] but use interpreter-only constructs (such
    /// as `checkcast`, `instanceof`, allowlisted `invokedynamic`,
    /// `Object.<init>`, pure JDK intrinsics, arena objects/arrays, or mod
    /// fields) that WebAssembly MVP lowering cannot emit yet.
    pub fn with_vm_interpreter(mut self, enabled: bool) -> Self {
        self.allow_vm_interpreter = enabled;
        self
    }

    /// Whether verified interpreter-only Tier-2 hooks are accepted instead of
    /// escalating to Tier 3.
    pub fn allows_vm_interpreter(&self) -> bool {
        self.allow_vm_interpreter
    }

    /// The AOT cache this compiler reads and writes.
    pub fn cache(&self) -> &WasmAotCache {
        &self.cache
    }

    /// Arena budget compiled hooks run under.
    pub fn arena_budget(&self) -> ArenaBudget {
        self.arena_budget
    }

    /// Derive the plan for `class_bytes` without compiling anything.
    pub fn plan(&self, class_bytes: &[u8]) -> Result<Tier2CompilationPlan, Tier2PipelineError> {
        Tier2CompilationPlan::from_class_bytes(class_bytes)
    }

    /// Compile one mod class.
    ///
    /// Per hook: AOT cache first (a hit does no verification and no lowering),
    /// then static verification, then lowering, then `put`. A corrupt entry is
    /// reported, invalidated and recompiled. Anything that fails is an explicit
    /// [`Tier3EscalationReason`] — the compiler never drops a hook silently and
    /// never caches a module the ABI cannot call.
    pub fn compile(
        &self,
        request: &Tier2CompileRequest<'_>,
    ) -> Result<Tier2CompileReport, Tier2PipelineError> {
        self.compile_inner(request, None)
    }

    /// Compile one mod class with a multi-class [`VerifiedClassPool`] holding
    /// the sibling classes from the same mod JAR (plus nested Jar-in-Jar
    /// libraries). Hooks whose single-class WASM lowering fails because they
    /// invoke verified sibling helpers or pool POJOs are transitively verified
    /// via [`VerifiedClassPool::verify_method_closure`] and dispatched zero-JVM.
    pub fn compile_with_pool(
        &self,
        request: &Tier2CompileRequest<'_>,
        pool: &VerifiedClassPool,
    ) -> Result<Tier2CompileReport, Tier2PipelineError> {
        self.compile_inner(request, Some(pool))
    }

    fn compile_inner(
        &self,
        request: &Tier2CompileRequest<'_>,
        pool: Option<&VerifiedClassPool>,
    ) -> Result<Tier2CompileReport, Tier2PipelineError> {
        let plan = self.plan(request.class_bytes)?;
        let class = parse_class_methods(request.class_bytes)?;
        let mut diagnostics = Vec::new();
        let mut escalations = plan.escalations().to_vec();
        let mut hooks = Vec::new();

        for target in plan.hooks() {
            let entry = target.entry.entry();
            if !target.entry.is_dispatchable() {
                escalations.push(shape_escalation(target, entry));
                continue;
            }
            let instance_method = is_instance_method(&class, target);
            // The shared opcode table decides first: an opcode outside it (or
            // outside the lowering) is an escalation with its own identity, not
            // a late verification or run-time failure (audit P0-6). When the
            // bounded Tier-2 VM interpreter backend is enabled, opcodes that
            // are in `TIER2_SUPPORTED_OPCODES` (`decoded_but_not_lowered`) are
            // verified with `verify_wide_method` (or transitive pool closure)
            // and dispatched zero-JVM.
            if let Err(reason) = opcode_gate(&class, target) {
                if self.allow_vm_interpreter
                    && matches!(
                        reason,
                        Tier3EscalationReason::UnsupportedOpcode {
                            decoded_but_not_lowered: true,
                            ..
                        }
                    )
                {
                    match verify_hook_with_pool(&class, target, pool) {
                        Ok(verified) => {
                            hooks.push(Tier2CompiledHook {
                                subscription: target.subscription.clone(),
                                class_name: target.class_name.clone(),
                                method_name: target.method_name.clone(),
                                method_descriptor: target.method_descriptor.clone(),
                                export_name: entry.export_name.to_string(),
                                wasm_bytes: Vec::new(),
                                required_imports: Vec::new(),
                                cache_hit: false,
                                verified_vm: Some(verified),
                                instance_method,
                            });
                        }
                        Err(verify_err) => escalations.push(verify_err),
                    }
                    continue;
                }
                escalations.push(reason);
                continue;
            }
            let key = WasmAotCacheKey {
                jar_sha256: request.jar_sha256,
                class_name: target.class_name.clone(),
                method_name: target.method_name.clone(),
                method_desc: target.method_descriptor.clone(),
                abi_rev: TIER2_ABI_REV,
            };
            match self.load_or_compile(&class, target, entry, &key, &mut diagnostics) {
                Ok((wasm_bytes, required_imports, cache_hit)) => {
                    hooks.push(Tier2CompiledHook {
                        subscription: target.subscription.clone(),
                        class_name: target.class_name.clone(),
                        method_name: target.method_name.clone(),
                        method_descriptor: target.method_descriptor.clone(),
                        export_name: entry.export_name.to_string(),
                        wasm_bytes,
                        required_imports,
                        cache_hit,
                        verified_vm: None,
                        instance_method,
                    });
                }
                Err(Tier3EscalationReason::WasmLoweringFailed { .. })
                    if self.allow_vm_interpreter =>
                {
                    match verify_hook_with_pool(&class, target, pool) {
                        Ok(verified) => {
                            hooks.push(Tier2CompiledHook {
                                subscription: target.subscription.clone(),
                                class_name: target.class_name.clone(),
                                method_name: target.method_name.clone(),
                                method_descriptor: target.method_descriptor.clone(),
                                export_name: entry.export_name.to_string(),
                                wasm_bytes: Vec::new(),
                                required_imports: Vec::new(),
                                cache_hit: false,
                                verified_vm: Some(verified),
                                instance_method,
                            });
                        }
                        Err(verify_err) => escalations.push(verify_err),
                    }
                }
                Err(Tier3EscalationReason::HandlerVerificationFailed { .. })
                    if self.allow_vm_interpreter && pool.is_some() =>
                {
                    match verify_hook_with_pool(&class, target, pool) {
                        Ok(verified) => {
                            hooks.push(Tier2CompiledHook {
                                subscription: target.subscription.clone(),
                                class_name: target.class_name.clone(),
                                method_name: target.method_name.clone(),
                                method_descriptor: target.method_descriptor.clone(),
                                export_name: entry.export_name.to_string(),
                                wasm_bytes: Vec::new(),
                                required_imports: Vec::new(),
                                cache_hit: false,
                                verified_vm: Some(verified),
                                instance_method,
                            });
                        }
                        Err(verify_err) => escalations.push(verify_err),
                    }
                }
                Err(reason) => escalations.push(reason),
            }
        }

        let outcome = if escalations.is_empty() {
            Tier2JarOutcome::ZeroJvmReady {
                hooks,
                arena_budget: self.arena_budget,
            }
        } else {
            Tier2JarOutcome::RequiresLazyJvm {
                lifted_hooks: hooks,
                escalations,
            }
        };
        Ok(Tier2CompileReport {
            class_name: plan.class_name().to_string(),
            outcome,
            diagnostics,
        })
    }

    /// Cache lookup → verify → lower → store, with the corrupt-entry path.
    fn load_or_compile(
        &self,
        class: &ParsedClassMethods,
        target: &Tier2HookTarget,
        entry: &'static Tier2AbiEntry,
        key: &WasmAotCacheKey,
        diagnostics: &mut Vec<Tier2Diagnostic>,
    ) -> Result<(Vec<u8>, Vec<String>, bool), Tier3EscalationReason> {
        match self.cache.get(key) {
            Ok(Some(cached)) => Ok((cached.wasm, cached.imports, true)),
            Ok(None) => self.compile_miss(class, target, entry, key, diagnostics),
            Err(CacheError::CorruptEntry) => {
                let path = self.cache.entry_path(key);
                diagnostics.push(Tier2Diagnostic::CorruptCacheEntry {
                    class_name: target.class_name.clone(),
                    method_name: target.method_name.clone(),
                    path: path.clone(),
                });
                match self.cache.invalidate_corrupt(key) {
                    Ok(true) => {
                        diagnostics.push(Tier2Diagnostic::CorruptCacheEntryInvalidated { path });
                    }
                    Ok(false) => {}
                    Err(error) => {
                        diagnostics.push(Tier2Diagnostic::CorruptCacheEntryInvalidationFailed {
                            path,
                            error,
                        });
                    }
                }
                self.compile_miss(class, target, entry, key, diagnostics)
            }
            Err(error) => Err(Tier3EscalationReason::CacheFailure {
                class_name: target.class_name.clone(),
                method_name: target.method_name.clone(),
                error,
            }),
        }
    }

    /// Verify, lower and store one hook.
    fn compile_miss(
        &self,
        class: &ParsedClassMethods,
        target: &Tier2HookTarget,
        entry: &'static Tier2AbiEntry,
        key: &WasmAotCacheKey,
        diagnostics: &mut Vec<Tier2Diagnostic>,
    ) -> Result<(Vec<u8>, Vec<String>, bool), Tier3EscalationReason> {
        let verified = verify_hook(class, target)?;
        let emitted = lower_hook(&verified, target, entry, is_instance_method(class, target))?;
        if let Err(error) = self
            .cache
            .put(key, &emitted.wasm_bytes, &emitted.required_imports)
        {
            diagnostics.push(Tier2Diagnostic::CacheWriteFailed {
                class_name: target.class_name.clone(),
                method_name: target.method_name.clone(),
                error,
            });
        }
        Ok((emitted.wasm_bytes, emitted.required_imports, false))
    }
}

/// JVMS §4.6 `ACC_STATIC` — `false` (an instance method) means local slot 0 is
/// `this` and the descriptor's parameters start at slot 1.
const ACC_STATIC: u16 = 0x0008;

/// Whether the hook is a JVM instance method.
///
/// The verifier executes instance and static methods identically, seeding
/// locals from `args`, but the WebAssembly lowering must know the difference:
/// `aload_1` in a `(L<event>;)V` instance handler is the event, while in a
/// static one it would be out of bounds. Defaulting to `true` (instance) for a
/// missing method is safe because `verify_hook` has already failed in that
/// case.
fn is_instance_method(class: &ParsedClassMethods, target: &Tier2HookTarget) -> bool {
    match class.methods.iter().find(|method| {
        method.name == target.method_name && method.descriptor == target.method_descriptor
    }) {
        Some(method) => method.access_flags & ACC_STATIC == 0,
        // `verify_hook` has already rejected a missing method.
        None => true,
    }
}

/// Pre-flight opcode gate: the shared Tier-2 opcode table decides whether a
/// hook may be compiled at all.
///
/// [`tier2_supported_opcode`] is the decoder's own set (the table
/// `tools/mod_tier_classifier.py` reads out of `decode_insn`), and
/// [`tier2_lowerable_opcode`] subtracts the arena/shuffle forms the WebAssembly
/// lowering cannot express yet. A hook is escalated here — with the exact
/// opcode and offset — instead of being promised a module and then failing
/// during verification or at run time.
fn opcode_gate(
    class: &ParsedClassMethods,
    target: &Tier2HookTarget,
) -> Result<(), Tier3EscalationReason> {
    let escalation = |offset: usize, opcode: u8, decoded_but_not_lowered: bool| {
        Tier3EscalationReason::UnsupportedOpcode {
            class_name: target.class_name.clone(),
            method_name: target.method_name.clone(),
            method_descriptor: target.method_descriptor.clone(),
            offset,
            opcode,
            decoded_but_not_lowered,
        }
    };
    let opcodes = match scan_method_opcodes(class, &target.method_name, &target.method_descriptor) {
        Ok(opcodes) => opcodes,
        // `DisallowedOpcode` is the gate itself: report it as the opcode
        // escalation. Any other decode error is a structural defect the
        // verifier reports with full context.
        Err(VmError::DisallowedOpcode { offset, opcode }) => {
            return Err(escalation(offset, opcode, false))
        }
        Err(_) => return Ok(()),
    };
    for (offset, opcode) in opcodes {
        if !tier2_supported_opcode(opcode) {
            return Err(escalation(offset, opcode, false));
        }
        if !tier2_lowerable_opcode(opcode) {
            return Err(escalation(offset, opcode, true));
        }
    }
    Ok(())
}

/// Statically verify one hook against the widened fail-closed subset,
/// optionally resolving transitive multi-class helper calls through `pool`.
fn verify_hook_with_pool(
    class: &ParsedClassMethods,
    target: &Tier2HookTarget,
    pool: Option<&VerifiedClassPool>,
) -> Result<VerifiedMethod, Tier3EscalationReason> {
    let result = match pool {
        Some(p) if p.get(&class.class_name).is_some() => p.verify_method_closure(
            &class.class_name,
            &target.method_name,
            &target.method_descriptor,
        ),
        _ => verify_wide_method(class, &target.method_name, &target.method_descriptor),
    };
    result.map_err(|error| Tier3EscalationReason::HandlerVerificationFailed {
        handler: target.escalation_handler(),
        error: Box::new(error),
    })
}

/// Statically verify one hook against the widened fail-closed subset.
fn verify_hook(
    class: &ParsedClassMethods,
    target: &Tier2HookTarget,
) -> Result<VerifiedMethod, Tier3EscalationReason> {
    verify_hook_with_pool(class, target, None)
}

/// Lower one verified hook to its ABI entry under the rev-3 import contract.
///
/// A lifted handler gets the emitter's `megu_on_event` entry trampoline; a
/// class-declared ABI entry is exported as-is. Both bind the rev-3
/// `host_event_*`/`host_entity_*` imports, which is what
/// `megu-wasm-mod-runtime` actually resolves.
fn lower_hook(
    verified: &VerifiedMethod,
    target: &Tier2HookTarget,
    entry: &'static Tier2AbiEntry,
    instance_method: bool,
) -> Result<EmittedWasmModule, Tier3EscalationReason> {
    emit_wasm_from_verified(
        verified,
        &WasmEmitOptions {
            export_name: entry.export_name.to_string(),
            emit_abi_version_export: true,
            import_module: TIER2_IMPORT_MODULE.to_string(),
            import_abi: WasmImportAbi::Rev3,
            instance_method,
            event_entry_trampoline: target.entry.needs_trampoline(),
        },
    )
    .map_err(|error| Tier3EscalationReason::WasmLoweringFailed {
        handler: target.escalation_handler(),
        error: Box::new(error),
    })
}

/// The exact escalation for a handler whose shape cannot serve its entry.
fn shape_escalation(
    target: &Tier2HookTarget,
    required: &'static Tier2AbiEntry,
) -> Tier3EscalationReason {
    let (params, result) = descriptor_shape(&target.method_descriptor).unwrap_or_default();
    Tier3EscalationReason::AbiEntryShapeUnsupported {
        handler: target.escalation_handler(),
        shapes: Box::new(AbiShapeMismatch {
            required_export: required.export_name,
            required_shape: required.shape(),
            lowered_shape: describe_shape(&params, result),
        }),
    }
}

// ---------------------------------------------------------------------------
// Per-hook arena lifetime
// ---------------------------------------------------------------------------

/// Pairs the per-hook [`HookValueArena`] with a scoped reset.
///
/// A hook's ephemeral value objects (block positions, item stacks, string
/// buffers) live exactly as long as one dispatch. [`Tier2HookRuntimeBridge`]
/// hands out a [`Tier2HookScope`] per dispatch and resets the arena when the
/// scope drops — including on unwind — so every handle minted by an earlier
/// tick is [`ArenaError::StaleHandle`] on the next one and stale handles can
/// never leak across ticks. The arena keeps its backing allocation warm, so
/// steady-state dispatch performs no allocation.
#[derive(Debug)]
pub struct Tier2HookRuntimeBridge {
    arena: HookValueArena,
    dispatches: u64,
}

impl Tier2HookRuntimeBridge {
    /// A bridge whose arena is bounded by `budget` (clamped to
    /// [`ArenaBudget::HARD`]).
    pub fn new(budget: ArenaBudget) -> Self {
        Self {
            arena: HookValueArena::with_budget(budget.clamped()),
            dispatches: 0,
        }
    }

    /// A bridge at the hard arena budget.
    pub fn with_hard_budget() -> Self {
        Self::new(ArenaBudget::HARD)
    }

    /// The arena, for inspection between dispatches.
    pub fn arena(&self) -> &HookValueArena {
        &self.arena
    }

    /// Number of scopes entered so far.
    pub fn dispatches(&self) -> u64 {
        self.dispatches
    }

    /// Begin one hook dispatch. The arena is reset when the scope drops.
    pub fn enter(&mut self) -> Tier2HookScope<'_> {
        self.dispatches = self.dispatches.saturating_add(1);
        let generation = self.arena.generation();
        Tier2HookScope {
            arena: &mut self.arena,
            generation,
        }
    }

    /// Run one hook dispatch under a scope that resets on exit.
    ///
    /// The higher-ranked bound keeps the returned value independent of the
    /// scope's borrow, so nothing a hook hands back can alias arena memory
    /// after the reset.
    pub fn dispatch<T>(
        &mut self,
        hook: impl for<'a, 'arena> FnOnce(&'a mut Tier2HookScope<'arena>) -> T,
    ) -> T {
        let mut scope = self.enter();
        hook(&mut scope)
    }
}

/// One hook dispatch's view of the arena. Dropping it ends the invocation.
#[derive(Debug)]
pub struct Tier2HookScope<'a> {
    arena: &'a mut HookValueArena,
    generation: u32,
}

impl Tier2HookScope<'_> {
    /// Generation tag of every handle this scope mints.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// Allocate one ephemeral value.
    pub fn alloc(&mut self, value: ArenaValue) -> Result<ArenaHandle, ArenaError> {
        self.arena.alloc(value)
    }

    /// Borrow a value minted by this dispatch.
    pub fn get(&self, handle: ArenaHandle) -> Result<&ArenaValue, ArenaError> {
        self.arena.get(handle)
    }

    /// Mutably borrow a value minted by this dispatch.
    pub fn get_mut(&mut self, handle: ArenaHandle) -> Result<&mut ArenaValue, ArenaError> {
        self.arena.get_mut(handle)
    }

    /// The declared kind behind a handle.
    pub fn kind(&self, handle: ArenaHandle) -> Result<&'static str, ArenaError> {
        self.arena.kind(handle)
    }

    /// Live objects in this dispatch.
    pub fn object_count(&self) -> usize {
        self.arena.object_count()
    }

    /// Arena payload bytes in this dispatch.
    pub fn bytes_used(&self) -> usize {
        self.arena.bytes_used()
    }

    /// The arena itself, for helpers that need its full surface
    /// (`string_buf_append`, `array_push`, ...).
    pub fn arena_mut(&mut self) -> &mut HookValueArena {
        self.arena
    }
}

impl Drop for Tier2HookScope<'_> {
    fn drop(&mut self) {
        self.arena.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abi_entry_table_matches_the_documented_shapes() {
        let names: Vec<&str> = MEGU_V1_ENTRIES
            .iter()
            .map(|entry| entry.export_name)
            .collect();
        assert_eq!(
            names,
            vec![
                "megu_on_load",
                "megu_on_tick",
                "megu_on_event",
                "megu_on_block_interact"
            ]
        );
        assert_eq!(MEGU_ON_EVENT_ENTRY.shape(), "(i32, i32) -> i32");
        assert_eq!(
            abi_entry("megu_on_event").map(|entry| entry.shape()),
            Some("(i32, i32) -> i32".to_string())
        );
        assert_eq!(abi_entry("megu_on_nope"), None);
        // The `megu_on_event` row is the same value in the table.
        assert_eq!(abi_entry("megu_on_event"), Some(&MEGU_ON_EVENT_ENTRY));
    }

    #[test]
    fn abi_entries_require_both_the_name_and_the_shape() {
        assert_eq!(
            abi_entry_for_method("megu_on_event", "(II)I"),
            Some(&MEGU_ON_EVENT_ENTRY)
        );
        // A helper that merely shares the shape is not an entry: the name is
        // part of the contract.
        assert_eq!(abi_entry_for_method("onEvent", "(II)I"), None);
        // A wrongly-shaped `megu_on_event` is not an entry either.
        assert_eq!(abi_entry_for_method("megu_on_event", "(I)I"), None);
        assert_eq!(abi_entry_for_method("megu_on_event", "(II)V"), None);
        assert_eq!(
            abi_entry_for_method("megu_on_tick", "(J)I").map(|entry| entry.export_name),
            Some("megu_on_tick")
        );
    }

    #[test]
    fn descriptor_shapes_are_derived_from_the_jvm_descriptor() {
        assert!(MEGU_ON_EVENT_ENTRY.accepts_descriptor("(II)I"));
        // The lifted NeoForge handler shape never spells `megu_on_event`
        // directly; the entry trampoline bridges it (see
        // `lifted_handlers_bind_the_entry_trampoline`).
        assert!(!MEGU_ON_EVENT_ENTRY.accepts_descriptor(
            "(Lnet/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent;)V"
        ));
        // References and strings lower to `i32`, long to `i64`, double to `f64`.
        assert_eq!(
            describe_shape(
                &[Tier2AbiValue::of_wide(WideType::Ref)],
                Some(Tier2AbiValue::of_wide(WideType::Str))
            ),
            "(i32) -> i32"
        );
        assert_eq!(
            describe_shape(
                &[
                    Tier2AbiValue::of_wide(WideType::Long),
                    Tier2AbiValue::of_wide(WideType::Double)
                ],
                Some(Tier2AbiValue::of_wide(WideType::Float))
            ),
            "(i64, f64) -> f32"
        );
        assert_eq!(
            descriptor_shape("(I)V"),
            Some((vec![Tier2AbiValue::I32], None))
        );
        assert_eq!(descriptor_shape("not-a-descriptor"), None);
    }

    #[test]
    fn lifted_handlers_bind_the_entry_trampoline() {
        // The real seedprotect handler shape: one reference parameter, void.
        assert!(trampoline_can_bridge(
            "(Lnet/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent;)V"
        ));
        assert!(trampoline_can_bridge("(Ljava/lang/Object;)V"));
        // Anything else is not the shape the bus lifter proves.
        assert!(!trampoline_can_bridge("(I)V"));
        assert!(!trampoline_can_bridge("(Ljava/lang/Object;)I"));
        assert!(!trampoline_can_bridge("(Ljava/lang/Object;Ljava/lang/Object;)V"));
        assert!(!trampoline_can_bridge("not-a-descriptor"));
        // The entry shape itself still needs no trampoline.
        assert!(!trampoline_can_bridge("(II)I"));
    }

    #[test]
    fn arena_bridge_invalidates_handles_when_the_scope_drops() {
        let mut bridge = Tier2HookRuntimeBridge::new(ArenaBudget::new(8, 4096, 8, 64));
        assert_eq!(bridge.dispatches(), 0);
        let handle = bridge.dispatch(|scope| {
            let handle = scope
                .alloc(ArenaValue::BlockPos { x: 1, y: 2, z: 3 })
                .expect("alloc");
            assert_eq!(scope.object_count(), 1);
            assert_eq!(
                scope.get(handle).expect("live"),
                &ArenaValue::BlockPos { x: 1, y: 2, z: 3 }
            );
            handle
        });
        // The scope dropped: the arena is empty and the handle is stale.
        assert_eq!(bridge.dispatches(), 1);
        assert_eq!(bridge.arena().object_count(), 0);
        assert_eq!(bridge.arena().bytes_used(), 0);
        let error = bridge.dispatch(|scope| scope.get(handle).unwrap_err());
        assert_eq!(error, ArenaError::StaleHandle);
        assert_eq!(bridge.dispatches(), 2);
        // The next dispatch mints handles of its own generation.
        let fresh = bridge.dispatch(|scope| {
            assert_eq!(scope.object_count(), 0);
            scope
                .alloc(ArenaValue::StringBuf(String::new()))
                .expect("alloc")
        });
        assert_ne!(fresh.generation, handle.generation);
    }

    #[test]
    fn outcome_and_escalation_surfaces_agree() {
        let outcome = Tier2JarOutcome::ZeroJvmReady {
            hooks: Vec::new(),
            arena_budget: ArenaBudget::HARD,
        };
        assert!(outcome.is_zero_jvm_ready());
        assert!(outcome.hooks().is_empty());
        assert!(outcome.escalations().is_empty());

        let reason = Tier3EscalationReason::AbiEntryShapeUnsupported {
            handler: EscalationHandler {
                class_name: "net.example.Mod".to_string(),
                method_name: "onTrample".to_string(),
                method_descriptor: "(Lnet/example/Event;)V".to_string(),
            },
            shapes: Box::new(AbiShapeMismatch {
                required_export: "megu_on_event",
                required_shape: "(i32, i32) -> i32".to_string(),
                lowered_shape: "(i32) -> ()".to_string(),
            }),
        };
        assert_eq!(reason.code(), "abi_entry_shape_unsupported");
        assert_eq!(reason.class_name(), "net.example.Mod");
        assert!(reason.to_string().contains("megu_on_event requires"));
        let outcome = Tier2JarOutcome::RequiresLazyJvm {
            lifted_hooks: Vec::new(),
            escalations: vec![reason],
        };
        assert!(!outcome.is_zero_jvm_ready());
        assert_eq!(outcome.escalations().len(), 1);
    }

    #[test]
    fn unreadable_class_bytes_are_a_hard_error() {
        let error =
            Tier2CompilationPlan::from_class_bytes(b"not a class").expect_err("must fail");
        assert!(matches!(&error, Tier2PipelineError::ClassParse(_)));
        assert!(error.to_string().contains("cannot parse class file"));
    }

    // -------------------------------------------------------------------
    // Canonical tier vocabulary (audit P1-8)
    // -------------------------------------------------------------------

    #[test]
    fn canonical_tier_names_match_the_python_classifier_schema() {
        // The exact constants `tools/mod_tier_classifier.py` publishes.
        assert_eq!(
            ModExecutionTier::Tier1DataDriven.as_str(),
            "tier1_data_driven"
        );
        assert_eq!(
            ModExecutionTier::Tier2ZeroJvmWasm.as_str(),
            "tier2_zero_jvm_wasm"
        );
        assert_eq!(
            ModExecutionTier::Tier3MinimalJvm.as_str(),
            "tier3_minimal_jvm"
        );
        assert_eq!(ModExecutionTier::Tier1DataDriven.rank(), 1);
        assert_eq!(ModExecutionTier::Tier2ZeroJvmWasm.rank(), 2);
        assert_eq!(ModExecutionTier::Tier3MinimalJvm.rank(), 3);
        // Both spellings the classifier publishes round-trip: the canonical
        // `TIER*` constants and the short `TIER_VOCABULARY` keys.
        for (name, tier) in [
            ("tier1", ModExecutionTier::Tier1DataDriven),
            ("tier1_data_driven", ModExecutionTier::Tier1DataDriven),
            ("tier2", ModExecutionTier::Tier2ZeroJvmWasm),
            ("tier2_zero_jvm_wasm", ModExecutionTier::Tier2ZeroJvmWasm),
            ("tier3", ModExecutionTier::Tier3MinimalJvm),
            ("tier3_minimal_jvm", ModExecutionTier::Tier3MinimalJvm),
        ] {
            assert_eq!(ModExecutionTier::from_python_tier(name), Some(tier), "{name}");
            assert_eq!(tier.python_report_tier(), tier.as_str());
        }
        // Anything the classifier does not publish is not a tier.
        for name in ["tier4", "", "tier2_subset_wasm", "tier3_lazy_jvm"] {
            assert_eq!(ModExecutionTier::from_python_tier(name), None, "{name}");
        }
    }

    #[test]
    fn adaptation_tier_conversions_do_not_call_the_jvm_shim_the_wasm_tier() {
        // `AdaptationTier::Tier2LiftedShim` is documented as the *bounded JVM
        // shim*, so it must never be read as the WASM tier.
        assert_eq!(
            ModExecutionTier::from_adaptation_tier(AdaptationTier::Tier2LiftedShim),
            ModExecutionTier::Tier3MinimalJvm
        );
        assert_eq!(
            ModExecutionTier::from_adaptation_tier(AdaptationTier::NativeBundle),
            ModExecutionTier::Tier1DataDriven
        );
        assert_eq!(
            ModExecutionTier::from_adaptation_tier(AdaptationTier::AutoSkipped),
            ModExecutionTier::Tier1DataDriven
        );
        assert_eq!(
            ModExecutionTier::from_adaptation_tier(AdaptationTier::Tier3FallbackRequired),
            ModExecutionTier::Tier3MinimalJvm
        );
        // The WASM tier is reachable only from the pipeline's own verdict.
        assert_eq!(
            ModExecutionTier::Tier2ZeroJvmWasm.to_adaptation_tier(),
            AdaptationTier::NativeBundle
        );
        assert_eq!(
            ModExecutionTier::Tier3MinimalJvm.to_adaptation_tier(),
            AdaptationTier::Tier3FallbackRequired
        );
        // Every `AdaptationTier` has a canonical tier.
        for tier in [
            AdaptationTier::AutoSkipped,
            AdaptationTier::NativeBundle,
            AdaptationTier::Tier2LiftedShim,
            AdaptationTier::Tier3FallbackRequired,
        ] {
            assert!(ModExecutionTier::from_python_tier(
                ModExecutionTier::from_adaptation_tier(tier).as_str()
            )
            .is_some());
        }
    }

    #[test]
    fn report_tier_follows_the_zero_jvm_verdict() {
        let ready = Tier2CompileReport {
            class_name: "net.example.Ready".to_string(),
            outcome: Tier2JarOutcome::ZeroJvmReady {
                hooks: Vec::new(),
                arena_budget: ArenaBudget::HARD,
            },
            diagnostics: Vec::new(),
        };
        assert!(ready.is_zero_jvm_ready());
        assert_eq!(ready.execution_tier(), ModExecutionTier::Tier2ZeroJvmWasm);
        assert_eq!(ready.unsupported_opcode(), None);

        let escalated = Tier2CompileReport {
            class_name: "net.example.Escalated".to_string(),
            outcome: Tier2JarOutcome::RequiresLazyJvm {
                lifted_hooks: Vec::new(),
                escalations: vec![Tier3EscalationReason::UnsupportedOpcode {
                    class_name: "net.example.Escalated".to_string(),
                    method_name: "onTick".to_string(),
                    method_descriptor: "(Lnet/example/Event;)V".to_string(),
                    offset: 12,
                    opcode: 0xBA,
                    decoded_but_not_lowered: false,
                }],
            },
            diagnostics: Vec::new(),
        };
        assert!(!escalated.is_zero_jvm_ready());
        assert_eq!(
            escalated.execution_tier(),
            ModExecutionTier::Tier3MinimalJvm
        );
        assert_eq!(escalated.unsupported_opcode(), Some(0xBA));
        let reason = &escalated.escalations()[0];
        assert_eq!(reason.code(), "unsupported_opcode");
        assert_eq!(reason.class_name(), "net.example.Escalated");
        assert!(reason.to_string().contains("outside the Tier-2 subset"));
    }

    // -------------------------------------------------------------------
    // Pre-flight opcode gate (audit P0-6)
    // -------------------------------------------------------------------

    fn hook_target(method_name: &str, descriptor: &str) -> Tier2HookTarget {
        Tier2HookTarget {
            subscription: None,
            class_name: "net.example.Gate".to_string(),
            method_name: method_name.to_string(),
            method_descriptor: descriptor.to_string(),
            entry: Tier2EntryTarget::Unsupported {
                required: abi_entry("megu_on_event").expect("entry"),
            },
        }
    }

    #[test]
    fn the_opcode_gate_is_the_shared_table_and_names_the_opcode() {
        use crate::bytecode_subset_vm::testkit::{ClassAssembler, MethodSpec};

        let code = |parts: &[&[u8]]| -> Vec<u8> { parts.concat() };

        // A hook whose body is deprecated `jsr` (0xA8, outside the 199-opcode table).
        let assembler = ClassAssembler::new("net/example/Gate");
        let bytes = assembler.finish(&[MethodSpec::static_method(
            "onTick",
            "(I)V",
            1,
            0,
            code(&[&[0xA8, 0x00, 0x03], &[0xB1]]),
        )]);
        let class = parse_class_methods(&bytes).expect("parse");
        let target = hook_target("onTick", "(I)V");
        let reason = opcode_gate(&class, &target).expect_err("jsr is outside the table");
        match reason {
            Tier3EscalationReason::UnsupportedOpcode {
                opcode,
                offset,
                decoded_but_not_lowered,
                ..
            } => {
                assert_eq!(opcode, 0xA8);
                assert_eq!(offset, 0);
                assert!(!decoded_but_not_lowered);
            }
            other => panic!("expected UnsupportedOpcode, got {other:?}"),
        }

        // `athrow` (0xBF) is decoded by the bounded Tier-2 VM interpreter, but
        // not lowered to WASM MVP.
        let assembler = ClassAssembler::new("net/example/GateThrow");
        let bytes = assembler.finish(&[MethodSpec::static_method(
            "onTick",
            "(I)V",
            1,
            0,
            code(&[&[0xBF], &[0xB1]]),
        )]);
        let class = parse_class_methods(&bytes).expect("parse");
        let target = hook_target("onTick", "(I)V");
        let reason = opcode_gate(&class, &target).expect_err("athrow is interpreter-only");
        match reason {
            Tier3EscalationReason::UnsupportedOpcode {
                opcode,
                offset,
                decoded_but_not_lowered,
                ..
            } => {
                assert_eq!(opcode, 0xBF);
                assert_eq!(offset, 0);
                assert!(decoded_but_not_lowered);
            }
            other => panic!("expected UnsupportedOpcode, got {other:?}"),
        }

        // A hook that allocates a primitive array: decoded, but the WASM
        // lowering cannot express it yet, so it is still not zero-JVM ready.
        let assembler = ClassAssembler::new("net/example/Gate");
        let bytes = assembler.finish(&[MethodSpec::static_method(
            "onTick",
            "(I)V",
            2,
            1,
            code(&[&[0x04], &[0xBC, 0x0A], &[0x57], &[0xB1]]),
        )]);
        let class = parse_class_methods(&bytes).expect("parse");
        let target = hook_target("onTick", "(I)V");
        let reason = opcode_gate(&class, &target).expect_err("arrays are interpreter-only");
        match reason {
            Tier3EscalationReason::UnsupportedOpcode {
                opcode,
                decoded_but_not_lowered,
                ..
            } => {
                assert_eq!(opcode, 0xBC);
                assert!(decoded_but_not_lowered);
            }
            other => panic!("expected UnsupportedOpcode, got {other:?}"),
        }

        // A hook made only of opcodes the table publishes passes the gate.
        let assembler = ClassAssembler::new("net/example/Gate");
        let bytes = assembler.finish(&[MethodSpec::static_method(
            "onTick",
            "(II)I",
            2,
            2,
            code(&[&[0x1A], &[0x1B], &[0x82], &[0xAC]]),
        )]);
        let class = parse_class_methods(&bytes).expect("parse");
        let target = hook_target("onTick", "(II)I");
        opcode_gate(&class, &target).expect("ixor is in the table");
    }
}
