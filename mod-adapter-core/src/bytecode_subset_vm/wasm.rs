// SPDX-License-Identifier: LGPL-3.0-or-later
//! Clean-room `.class` → WebAssembly MVP lowering: emit options, the module record, the LEB and
//! section writers, and the host-import binding tables.

use super::*;

// ---------------------------------------------------------------------------
// Clean-room `.class` → WebAssembly MVP lowering
// ---------------------------------------------------------------------------

/// Options for [`emit_wasm_from_verified`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WasmEmitOptions {
    /// Export name of the lowered method (`megu_on_tick`,
    /// `megu_block_interact`, a hook entry point, ...). When
    /// [`Self::event_entry_trampoline`] is set, this names the trampoline and
    /// the lowered method itself stays private to the module.
    pub export_name: String,
    /// Emit `megu_abi_version() -> i32 { 1 }` and export it, which is what
    /// `megu-wasm-mod-runtime` requires before it will load a module.
    pub emit_abi_version_export: bool,
    /// Import module name for host calls (`megu_v1` by default — the
    /// runtime binds `env` and `megu_v1`).
    pub import_module: String,
    /// Host-import contract the emitted calls bind to
    /// ([`WasmImportAbi::Vm`] by default, which keeps historical output
    /// byte-identical).
    pub import_abi: WasmImportAbi,
    /// `true` when the lowered method is a JVM *instance* method, so local
    /// slot 0 is `this` and the descriptor's parameters start at slot 1.
    ///
    /// The emitted function still takes exactly the descriptor's parameters
    /// (the JVM receiver is not a value the subset can materialize); this
    /// flag only aligns the JVM-slot → WASM-local map, without which
    /// `aload_1` in a `(L<event>;)V` handler would read an uninitialized
    /// local instead of the event argument.
    pub instance_method: bool,
    /// Emit the rev-3 `megu_on_event(hook_id: i32, ctx: i32) -> i32` entry
    /// trampoline around the lowered method and export it under
    /// [`Self::export_name`].
    ///
    /// Requires [`WasmImportAbi::Rev3`] and a `(L<event>;)V`-shaped method:
    /// the trampoline passes the ABI's `ctx` handle as the handler's single
    /// event parameter and returns the host's cancellation flag as the
    /// entry status (`EVENT_RESULT_CANCEL` = `1`) when the body changed it,
    /// `0` otherwise.
    pub event_entry_trampoline: bool,
}

impl Default for WasmEmitOptions {
    fn default() -> Self {
        Self {
            export_name: "megu_on_tick".to_string(),
            emit_abi_version_export: true,
            import_module: "megu_v1".to_string(),
            import_abi: WasmImportAbi::Vm,
            instance_method: false,
            event_entry_trampoline: false,
        }
    }
}

/// One emitted WebAssembly MVP module plus the facts a loader needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmittedWasmModule {
    /// The complete module bytes, starting with `\0asm\x01\x00\x00\x00`.
    pub wasm_bytes: Vec<u8>,
    /// Import names (`host_*`) the module requires, in index order.
    pub required_imports: Vec<String>,
    /// Export names in declaration order (`export_name` first).
    pub exported_functions: Vec<String>,
    /// The source method's `max_locals`.
    pub max_locals: u16,
}

/// WebAssembly MVP value types (0x7C..0x7F).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WasmKind {
    I32,
    I64,
    F32,
    F64,
}

impl WasmKind {
    pub(super) fn byte(self) -> u8 {
        match self {
            Self::I32 => 0x7F,
            Self::I64 => 0x7E,
            Self::F32 => 0x7D,
            Self::F64 => 0x7C,
        }
    }

    /// The WASM shape of one JVM value kind: references and string
    /// handles travel as opaque `i32` handles.
    pub(super) fn of(ty: WideType) -> Self {
        match ty {
            WideType::Int | WideType::Ref | WideType::Str => Self::I32,
            WideType::Long => Self::I64,
            WideType::Float => Self::F32,
            WideType::Double => Self::F64,
        }
    }
}

/// Unsigned LEB128.
pub(super) fn push_u32_leb(out: &mut Vec<u8>, mut value: u32) {
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

/// Signed LEB128 (used for `i32`/`i64` constants and all immediates that
/// the MVP encodes as `s32`/`s64`).
pub(super) fn push_i64_leb(out: &mut Vec<u8>, mut value: i64) {
    loop {
        let byte = (value as u8) & 0x7F;
        value >>= 7;
        let sign = byte & 0x40 != 0;
        if (value == 0 && !sign) || (value == -1 && sign) {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

pub(super) fn push_i32_leb(out: &mut Vec<u8>, value: i32) {
    push_i64_leb(out, i64::from(value));
}

/// One whole section: id, payload length, payload.
pub(super) fn push_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
    out.push(id);
    push_u32_leb(out, payload.len() as u32);
    out.extend_from_slice(payload);
}

/// A WASM `name` (length-prefixed UTF-8).
pub(super) fn push_name(out: &mut Vec<u8>, name: &str) {
    push_u32_leb(out, name.len() as u32);
    out.extend_from_slice(name.as_bytes());
}

/// `CamelCase` → `snake_case`, used to derive an import name from a host
/// call's own variant name (`EntityGetPosX` → `entity_get_pos_x`).
pub(super) fn snake_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let mut previous_lower = false;
    for ch in name.chars() {
        if ch.is_ascii_uppercase() {
            if previous_lower {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
            previous_lower = false;
        } else {
            out.push(ch);
            previous_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        }
    }
    out
}

impl HostCallKind {
    /// Stable operator-facing name (the variant name).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PlayerGetHealth => "PlayerGetHealth",
            Self::PlayerSetHealth => "PlayerSetHealth",
            Self::PlayerSendMessage => "PlayerSendMessage",
            Self::PlayerGiveItem => "PlayerGiveItem",
            Self::LevelGetBlock => "LevelGetBlock",
            Self::LevelSetBlock => "LevelSetBlock",
            Self::EventGetDamage => "EventGetDamage",
            Self::EventSetDamage => "EventSetDamage",
            Self::EventCancel => "EventCancel",
            Self::EventGetPlayer => "EventGetPlayer",
            Self::EventGetEntity => "EventGetEntity",
            Self::EventGetLevel => "EventGetLevel",
            Self::EventGetPos => "EventGetPos",
            Self::EventGetBlockState => "EventGetBlockState",
            Self::EventGetServer => "EventGetServer",
            Self::EventGetDispatcher => "EventGetDispatcher",
            Self::EventIsCanceled => "EventIsCanceled",
            Self::EventSetCanceled => "EventSetCanceled",
            Self::MathMaxFloat => "MathMaxFloat",
            Self::MathMinFloat => "MathMinFloat",
            Self::MathClampFloat => "MathClampFloat",
        }
    }

    /// The WebAssembly host-import name of this call.
    pub fn import_name(&self) -> String {
        format!("host_{}", snake_case(self.as_str()))
    }
}

impl ModHostCall {
    /// Stable operator-facing name (the variant name).
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::EntityGetPosX => "EntityGetPosX",
            Self::EntityGetPosY => "EntityGetPosY",
            Self::EntityGetPosZ => "EntityGetPosZ",
            Self::EntityGetDeltaMovementY => "EntityGetDeltaMovementY",
            Self::EntitySetDeltaMovement => "EntitySetDeltaMovement",
            Self::EntityIsOnGround => "EntityIsOnGround",
            Self::EntityIsInWater => "EntityIsInWater",
            Self::EntityHurt => "EntityHurt",
            Self::EntityHeal => "EntityHeal",
            Self::EntityHasEffect => "EntityHasEffect",
            Self::EntityAddEffect => "EntityAddEffect",
            Self::EntityGetTypeId => "EntityGetTypeId",
            Self::ItemStackGetId => "ItemStackGetId",
            Self::ItemStackGetCount => "ItemStackGetCount",
            Self::ItemStackShrink => "ItemStackShrink",
            Self::ItemStackGrow => "ItemStackGrow",
            Self::ItemStackIsEmpty => "ItemStackIsEmpty",
            Self::ItemStackGetDamage => "ItemStackGetDamage",
            Self::ItemStackSetDamage => "ItemStackSetDamage",
            Self::ItemStackIsTag => "ItemStackIsTag",
            Self::BlockPosGetX => "BlockPosGetX",
            Self::BlockPosGetY => "BlockPosGetY",
            Self::BlockPosGetZ => "BlockPosGetZ",
            Self::BlockPosAbove => "BlockPosAbove",
            Self::BlockPosBelow => "BlockPosBelow",
            Self::BlockStateGetBlockId => "BlockStateGetBlockId",
            Self::BlockStateIsTag => "BlockStateIsTag",
            Self::BlockStateGetIntProperty => "BlockStateGetIntProperty",
            Self::LevelGetGameTime => "LevelGetGameTime",
            Self::LevelIsClientSide => "LevelIsClientSide",
            Self::LevelIsRaining => "LevelIsRaining",
            Self::LevelGetDimensionId => "LevelGetDimensionId",
            Self::LevelPlaySound => "LevelPlaySound",
            Self::LevelGetRandom => "LevelGetRandom",
            Self::RandomNextInt => "RandomNextInt",
            Self::RandomNextFloat => "RandomNextFloat",
            Self::RandomNextDouble => "RandomNextDouble",
            Self::ContainerGetSlotCount => "ContainerGetSlotCount",
            Self::ContainerGetItemCount => "ContainerGetItemCount",
            Self::EnergyGetStored => "EnergyGetStored",
            Self::EnergyExtract => "EnergyExtract",
            Self::EnergyInsert => "EnergyInsert",
            Self::FluidGetAmount => "FluidGetAmount",
            Self::MathAbsFloat => "MathAbsFloat",
            Self::MathAbsInt => "MathAbsInt",
            Self::MathFloorDouble => "MathFloorDouble",
            Self::MathCeilDouble => "MathCeilDouble",
            Self::MathSqrtDouble => "MathSqrtDouble",
            Self::MathSinDouble => "MathSinDouble",
            Self::MathCosDouble => "MathCosDouble",
            Self::MathClampInt => "MathClampInt",
            Self::MathClampDouble => "MathClampDouble",
        }
    }

    /// The WebAssembly host-import name of this call.
    pub fn import_name(&self) -> String {
        format!("host_{}", snake_case(self.as_str()))
    }
}

/// A lowered host call: either an allowlisted narrow call or one of the
/// multi-subsystem calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LoweredCall {
    Narrow(HostCallKind),
    Mod(ModHostCall),
}

impl LoweredCall {
    /// Parameter types in push order, receiver first.
    pub(super) fn params(self) -> Vec<WideType> {
        match self {
            Self::Narrow(kind) => {
                let sig = kind.signature();
                let mut types = Vec::with_capacity(sig.params.len() + 1);
                if let Some(receiver) = sig.receiver {
                    types.push(WideType::from(receiver));
                }
                types.extend(sig.params.iter().copied().map(WideType::from));
                types
            }
            Self::Mod(kind) => kind.signature().popped_types(),
        }
    }

    pub(super) fn result(self) -> Option<WideType> {
        match self {
            Self::Narrow(kind) => kind.signature().result.map(WideType::from),
            Self::Mod(kind) => kind.signature().result,
        }
    }

    pub(super) fn import_name(self) -> String {
        match self {
            Self::Narrow(kind) => kind.import_name(),
            Self::Mod(kind) => kind.import_name(),
        }
    }
}

// ---------------------------------------------------------------------------
// Host-import contracts
// ---------------------------------------------------------------------------

/// Which host-import contract an emitted module binds its calls to.
///
/// * [`Self::Vm`] — the subset VM's own import vocabulary
///   ([`HostCallKind::import_name`] plus each call's narrow signature). This
///   is the historical emitter output and stays the default, so existing
///   modules remain byte-identical.
/// * [`Self::Rev3`] — `megu-wasm-mod-runtime` contract revision 3: the eight
///   `host_event_*`/`host_entity_*` bindings exactly as
///   `wasm-mod-runtime/src/abi.rs` declares them and `HostBinding::resolve`
///   enforces at instantiation. A call the contract does not bind is a hard
///   lowering failure, never an unbound import in a module the runtime would
///   reject on load.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WasmImportAbi {
    /// The subset VM's own host-call vocabulary.
    #[default]
    Vm,
    /// `megu_v1` contract revision 3 (`host_event_*` / `host_entity_*`).
    Rev3,
}

/// `megu_v1` rev-3 event-context field ids the lowering passes to
/// `host_event_get_i32`/`host_event_set_i32`/`host_event_get_f32`/
/// `host_event_set_f32`.
///
/// Owner: `wasm-mod-runtime/src/abi.rs` (`EVENT_FIELD_DAMAGE = 1`,
/// `EVENT_FIELD_ENTITY_HANDLE = 5`, `EVENT_FIELD_PLAYER_HANDLE = 6`,
/// `EVENT_FIELD_CANCELLED = 7`). `mod-adapter-core` cannot import those
/// constants (the runtime is a dev-dependency of this crate), so they are
/// mirrored once here and `tests/tier2_zero_jvm_e2e_tests.rs` pins them
/// against the real constants and against a host that only answers them.
pub const REV3_EVENT_FIELD_DAMAGE: i32 = 1;
/// `EVENT_FIELD_ENTITY_HANDLE` — the event's subject entity handle.
pub const REV3_EVENT_FIELD_ENTITY_HANDLE: i32 = 5;
/// `EVENT_FIELD_PLAYER_HANDLE` — the acting player handle.
pub const REV3_EVENT_FIELD_PLAYER_HANDLE: i32 = 6;
/// `EVENT_FIELD_CANCELLED` — the event's cancellation flag.
pub const REV3_EVENT_FIELD_CANCELLED: i32 = 7;

/// How a JVM host call maps onto one host import's parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ImportLayout {
    /// The import's parameters are the JVM receiver and declared arguments,
    /// in order.
    Stack,
    /// `(receiver, field_id, args...)`: the contract takes an `i32` field
    /// selector between the context handle and the JVM argument.
    EventField(i32),
}

/// How the import's result maps onto the JVM call's result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ImportResultBridge {
    /// Store the import result as the JVM call's result.
    Same,
    /// The JVM call is `void`; the contract's `i32` status is dropped.
    DropStatus,
    /// The JVM call is `boolean`; the contract's `0 == success` status
    /// becomes the boolean (`i32.eqz`).
    StatusAsBool,
}

/// One resolved host import: the contract name, the WASM signature the
/// contract declares, and the stack mapping for the call site using it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WasmImportBinding {
    /// Import name inside the `megu_v1` module.
    pub(super) import: String,
    /// Parameter kinds, left to right, as the contract declares them.
    pub(super) params: Vec<WideType>,
    /// Result kind as the contract declares it.
    pub(super) result: Option<WideType>,
    /// Where the field id goes (rev-3 field accessors).
    pub(super) layout: ImportLayout,
    /// How the contract result reaches the JVM operand stack.
    pub(super) bridge: ImportResultBridge,
}

impl HostCallKind {
    /// The rev-3 `megu_v1` binding of this call.
    ///
    /// Every name, signature and field id is a `wasm-mod-runtime/src/abi.rs`
    /// fact; this is the one mirror of the narrow host calls that contract
    /// revision 3 can express, kept next to the lowering that emits it. A
    /// call with no binding is [`VmError::UnsupportedWasmLowering`]: emitting
    /// its VM-only import name would produce a module the runtime rejects.
    pub(super) fn rev3_binding(self) -> Result<WasmImportBinding, &'static str> {
        let (import, params, result, layout, bridge): (
            &'static str,
            Vec<WideType>,
            Option<WideType>,
            ImportLayout,
            ImportResultBridge,
        ) = match self {
            // `player.getHealth()F` / `player.setHealth(F)V` — rev 3 addresses
            // a player through the same entity handle it passes hooks.
            Self::PlayerGetHealth => (
                "host_entity_get_health",
                vec![WideType::Ref],
                Some(WideType::Float),
                ImportLayout::Stack,
                ImportResultBridge::Same,
            ),
            Self::PlayerSetHealth => (
                "host_entity_set_health",
                vec![WideType::Ref, WideType::Float],
                Some(WideType::Int),
                ImportLayout::Stack,
                ImportResultBridge::DropStatus,
            ),
            // `event.getDamage()F` / `event.setDamage(F)V`.
            Self::EventGetDamage => (
                "host_event_get_f32",
                vec![WideType::Ref, WideType::Int],
                Some(WideType::Float),
                ImportLayout::EventField(REV3_EVENT_FIELD_DAMAGE),
                ImportResultBridge::Same,
            ),
            Self::EventSetDamage => (
                "host_event_set_f32",
                vec![WideType::Ref, WideType::Int, WideType::Float],
                Some(WideType::Int),
                ImportLayout::EventField(REV3_EVENT_FIELD_DAMAGE),
                ImportResultBridge::DropStatus,
            ),
            // `event.cancel()V`.
            Self::EventCancel => (
                "host_event_cancel",
                vec![WideType::Ref],
                Some(WideType::Int),
                ImportLayout::Stack,
                ImportResultBridge::DropStatus,
            ),
            // `event.getEntity()L.../Entity;` and
            // `event.getPlayer()L.../Player;` travel as opaque handles.
            Self::EventGetEntity => (
                "host_event_get_i32",
                vec![WideType::Ref, WideType::Int],
                Some(WideType::Int),
                ImportLayout::EventField(REV3_EVENT_FIELD_ENTITY_HANDLE),
                ImportResultBridge::Same,
            ),
            Self::EventGetPlayer => (
                "host_event_get_i32",
                vec![WideType::Ref, WideType::Int],
                Some(WideType::Int),
                ImportLayout::EventField(REV3_EVENT_FIELD_PLAYER_HANDLE),
                ImportResultBridge::Same,
            ),
            // `event.isCanceled()Z` / `event.setCanceled(Z)V`.
            Self::EventIsCanceled => (
                "host_event_get_i32",
                vec![WideType::Ref, WideType::Int],
                Some(WideType::Int),
                ImportLayout::EventField(REV3_EVENT_FIELD_CANCELLED),
                ImportResultBridge::Same,
            ),
            Self::EventSetCanceled => (
                "host_event_set_i32",
                vec![WideType::Ref, WideType::Int, WideType::Int],
                Some(WideType::Int),
                ImportLayout::EventField(REV3_EVENT_FIELD_CANCELLED),
                ImportResultBridge::DropStatus,
            ),
            Self::EventGetPos
            | Self::EventGetLevel
            | Self::EventGetBlockState
            | Self::EventGetServer
            | Self::EventGetDispatcher => {
                return Err("rev-3 event context carries no object handle for this accessor")
            }
            Self::PlayerSendMessage
            | Self::PlayerGiveItem
            | Self::LevelGetBlock
            | Self::LevelSetBlock => return Err("rev-3 host imports carry no string payload"),
            Self::MathMaxFloat | Self::MathMinFloat | Self::MathClampFloat => {
                return Err("rev-3 has no pure-math host import")
            }
        };
        Ok(WasmImportBinding {
            import: import.to_string(),
            params,
            result,
            layout,
            bridge,
        })
    }
}

impl ModHostCall {
    /// The rev-3 `megu_v1` binding of this call; the contract binds exactly
    /// one multi-subsystem call, `entity.hurt(F)Z`.
    pub(super) fn rev3_binding(self) -> Result<WasmImportBinding, &'static str> {
        match self {
            Self::EntityHurt => Ok(WasmImportBinding {
                import: "host_entity_hurt".to_string(),
                params: vec![WideType::Ref, WideType::Float],
                result: Some(WideType::Int),
                layout: ImportLayout::Stack,
                // The import reports a host status (`0` = applied), while the
                // JVM method returns `Z` = "damage was applied"; the status
                // is inverted into the boolean instead of being passed
                // through (`0` would read as `false`).
                bridge: ImportResultBridge::StatusAsBool,
            }),
            _ => Err("rev-3 binds no entity/item/position/level accessor for this call"),
        }
    }
}

impl LoweredCall {
    /// The host import this call resolves to under `abi`.
    pub(super) fn binding(self, abi: WasmImportAbi) -> Result<WasmImportBinding, VmError> {
        match abi {
            WasmImportAbi::Vm => Ok(WasmImportBinding {
                import: self.import_name(),
                params: self.params(),
                result: self.result(),
                layout: ImportLayout::Stack,
                bridge: ImportResultBridge::Same,
            }),
            WasmImportAbi::Rev3 => match self {
                Self::Narrow(kind) => kind.rev3_binding(),
                Self::Mod(kind) => kind.rev3_binding(),
            }
            .map_err(VmError::UnsupportedWasmLowering),
        }
    }

    /// `true` when the call can change the dispatched event's cancellation
    /// state — the fact the `megu_on_event` entry status must carry back.
    pub(super) fn mutates_event_cancellation(self) -> bool {
        matches!(
            self,
            Self::Narrow(HostCallKind::EventCancel | HostCallKind::EventSetCanceled)
        )
    }
}

/// Control-flow successors of one verified instruction.
pub(super) fn insn_successors(insns: &[Insn], pc: usize) -> Vec<usize> {
    let mut successors: Vec<usize> = Vec::with_capacity(4);
    match &insns[pc] {
        Insn::If { target, .. }
        | Insn::IfICmp { target, .. }
        | Insn::IfACmp { target, .. }
        | Insn::IfNull { target, .. } => {
            successors.push(*target);
            if pc + 1 < insns.len() {
                successors.push(pc + 1);
            }
        }
        Insn::Goto { target } => successors.push(*target),
        Insn::TableSwitch {
            targets, default, ..
        }
        | Insn::LookupSwitch {
            targets, default, ..
        } => {
            successors.extend(targets.iter().copied());
            successors.push(*default);
        }
        _ if insns[pc].falls_through() && pc + 1 < insns.len() => {
            successors.push(pc + 1);
        }
        _ => {}
    }
    successors
}

/// Emitter state: one module under construction.
pub(super) struct WasmEmitter {
    /// Code bytes of the exported function body.
    pub(super) code: Vec<u8>,
    /// Host imports, in index order.
    pub(super) imports: Vec<WasmImport>,
    /// Host-import contract every entry in `imports` uses.
    pub(super) abi: WasmImportAbi,
    /// `(JVM slot, WASM local index)`; parameters come first.
    pub(super) locals: Vec<(usize, u32)>,
    /// Declared local kinds, in local-index order (parameters excluded).
    pub(super) local_kinds: Vec<WasmKind>,
    /// Local index of the dispatch program counter.
    pub(super) pc_local: u32,
    pub(super) scratch_i32: [u32; 2],
    pub(super) scratch_i64: [u32; 2],
    pub(super) scratch_f32: u32,
    pub(super) scratch_f64: u32,
    /// Number of dispatch blocks (one per instruction).
    pub(super) blocks: usize,
}

impl WasmEmitter {
    pub(super) fn local_of(&self, slot: usize) -> Option<u32> {
        self.locals
            .iter()
            .find(|(s, _)| *s == slot)
            .map(|(_, index)| *index)
    }

    pub(super) fn emit_u32(&mut self, value: u32) {
        push_u32_leb(&mut self.code, value);
    }

    pub(super) fn emit_i32(&mut self, value: i32) {
        push_i32_leb(&mut self.code, value);
    }

    pub(super) fn emit_i64(&mut self, value: i64) {
        push_i64_leb(&mut self.code, value);
    }

    pub(super) fn emit_f32_const(&mut self, value: f32) {
        self.code.push(0x43);
        self.code.extend_from_slice(&value.to_bits().to_le_bytes());
    }

    pub(super) fn emit_f64_const(&mut self, value: f64) {
        self.code.push(0x44);
        self.code.extend_from_slice(&value.to_bits().to_le_bytes());
    }

    pub(super) fn emit_memarg(&mut self, offset: usize) {
        // align = 0 (2^0 bytes) is always a legal, weaker alignment.
        self.emit_u32(0);
        self.emit_u32(offset as u32);
    }

    /// Open the store for stack element `index`: pushes the address, so
    /// the caller emits the value bytes next and then [`Self::end_result`].
    pub(super) fn begin_result(&mut self, _index: usize) {
        self.code.push(0x41); // i32.const
        self.emit_i32(0);
    }

    /// Close the store opened by [`Self::begin_result`]: the value on the
    /// WASM stack is converted to its 64-bit bit pattern and stored.
    pub(super) fn end_result(&mut self, index: usize, kind: WasmKind) {
        match kind {
            WasmKind::I32 => self.code.push(0xAD), // i64.extend_i32_u
            WasmKind::I64 => {}
            WasmKind::F32 => {
                self.code.push(0xBB); // f64.promote_f32
                self.code.push(0xBD); // i64.reinterpret_f64
            }
            WasmKind::F64 => self.code.push(0xBD), // i64.reinterpret_f64
        }
        self.code.push(0x37); // i64.store
        self.emit_memarg(index * 8);
    }

    /// Load the raw 64-bit bit pattern of stack element `index`.
    pub(super) fn load_bits(&mut self, index: usize) {
        self.code.push(0x41); // i32.const
        self.emit_i32(0);
        self.code.push(0x29); // i64.load
        self.emit_memarg(index * 8);
    }

    /// Load stack element `index` as `kind`.
    pub(super) fn load(&mut self, index: usize, kind: WasmKind) {
        self.load_bits(index);
        match kind {
            WasmKind::I32 => self.code.push(0xA7), // i32.wrap_i64
            WasmKind::I64 => {}
            WasmKind::F32 => {
                self.code.push(0xBF); // f64.reinterpret_i64
                self.code.push(0xB6); // f32.demote_f64
            }
            WasmKind::F64 => self.code.push(0xBF), // f64.reinterpret_i64
        }
    }

    pub(super) fn push_const_i32(&mut self, index: usize, value: i32) {
        self.begin_result(index);
        self.code.push(0x41);
        self.emit_i32(value);
        self.end_result(index, WasmKind::I32);
    }

    pub(super) fn push_const_i64(&mut self, index: usize, value: i64) {
        self.begin_result(index);
        self.code.push(0x42);
        self.emit_i64(value);
        self.end_result(index, WasmKind::I64);
    }

    pub(super) fn push_const_f32(&mut self, index: usize, value: f32) {
        self.begin_result(index);
        self.emit_f32_const(value);
        self.end_result(index, WasmKind::F32);
    }

    pub(super) fn push_const_f64(&mut self, index: usize, value: f64) {
        self.begin_result(index);
        self.emit_f64_const(value);
        self.end_result(index, WasmKind::F64);
    }

    /// Set the dispatch pc and jump back to the dispatcher of case `pc`.
    pub(super) fn jump_to(&mut self, target: usize, pc: usize) {
        self.code.push(0x41); // i32.const
        self.emit_i32(target as i32);
        self.code.push(0x21); // local.set
        self.emit_u32(self.pc_local);
        self.code.push(0x0C); // br
        self.emit_u32((self.blocks - pc) as u32);
    }

    /// One host import index, interning the import on first use.
    pub(super) fn import_index(&mut self, call: LoweredCall, binding: WasmImportBinding) -> usize {
        match self
            .imports
            .iter()
            .position(|existing| existing.call == call)
        {
            Some(index) => index,
            None => {
                self.imports.push(WasmImport { call, binding });
                self.imports.len() - 1
            }
        }
    }

    /// Park the single WASM value on top of the stack in a scratch local,
    /// then store it into the lowering's operand-stack cell `index`.
    pub(super) fn store_stack_value(&mut self, index: usize, kind: WasmKind) {
        let scratch = self.scratch_for(kind);
        self.code.push(0x21); // local.set
        self.emit_u32(scratch);
        self.begin_result(index);
        self.code.push(0x20); // local.get
        self.emit_u32(scratch);
        self.end_result(index, kind);
    }
}

/// One interned host import: the call site identity plus the contract
/// binding (name, signature, argument layout) it resolves to.
#[derive(Clone, Debug)]
pub(super) struct WasmImport {
    pub(super) call: LoweredCall,
    pub(super) binding: WasmImportBinding,
}

/// Parse the local-slot kind map for `method`: parameters from the
/// descriptor, then every load/store/iinc use. A slot used with two
/// different kinds (including the high half of a `long`/`double`) makes
/// the method inexpressible with typed WASM locals, so it fails closed.
pub(super) fn wasm_local_kinds(
    method: &VerifiedMethod,
    descriptor: &ParsedDescriptor,
    param_base: usize,
) -> Result<Vec<(usize, WideType)>, VmError> {
    let conflict = || {
        Err(VmError::UnsupportedWasmLowering(
            "local slot is reused with a different type",
        ))
    };
    // `None` marks the high half of a category-2 slot (JVMS §2.6.1), which
    // no instruction may address on its own. `param_base` is 1 for an
    // instance method (slot 0 is `this`) and 0 for a static one.
    let mut kinds: Vec<(usize, Option<WideType>)> = Vec::new();
    let mut slot = param_base;
    for param in &descriptor.params {
        kinds.push((slot, Some(*param)));
        if param.slot_width() == 2 {
            kinds.push((slot + 1, None));
        }
        slot += param.slot_width();
    }
    for insn in &method.insns {
        let use_kind = match insn {
            Insn::ILoad(s) | Insn::IStore(s) | Insn::IInc { slot: s, .. } => {
                Some((*s, WideType::Int))
            }
            Insn::FLoad(s) | Insn::FStore(s) => Some((*s, WideType::Float)),
            Insn::ALoad(s) | Insn::AStore(s) => Some((*s, WideType::Ref)),
            Insn::LLoad(s) | Insn::LStore(s) => Some((*s, WideType::Long)),
            Insn::DLoad(s) | Insn::DStore(s) => Some((*s, WideType::Double)),
            _ => None,
        };
        let Some((slot, ty)) = use_kind else { continue };
        if slot >= method.max_locals {
            return Err(VmError::LocalIndexOutOfBounds { index: slot });
        }
        if ty.slot_width() == 2 && slot + 1 >= method.max_locals {
            return Err(VmError::LocalIndexOutOfBounds { index: slot });
        }
        match kinds.iter_mut().find(|(existing, _)| *existing == slot) {
            Some((_, existing)) => match existing {
                Some(previous) if *previous != ty => return conflict(),
                Some(_) => {}
                None => {
                    if ty.slot_width() != 1 {
                        // `slot` is a wide value's high half; a category-2
                        // value cannot start there either.
                        return conflict();
                    }
                    *existing = Some(ty);
                }
            },
            None => kinds.push((slot, Some(ty))),
        }
        if ty.slot_width() == 2 {
            match kinds.iter_mut().find(|(existing, _)| *existing == slot + 1) {
                Some((_, Some(_))) => return conflict(),
                Some((_, existing)) => *existing = None,
                None => kinds.push((slot + 1, None)),
            }
        }
    }
    let mut typed: Vec<(usize, WideType)> = kinds
        .into_iter()
        .filter_map(|(slot, kind)| kind.map(|kind| (slot, kind)))
        .collect();
    typed.sort_by_key(|(slot, _)| *slot);
    Ok(typed)
}
