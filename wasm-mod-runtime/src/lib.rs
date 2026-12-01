// SPDX-License-Identifier: LGPL-3.0-or-later

//! `megu-wasm-mod-runtime` — the safe Rust→WASM native mod runtime.
//!
//! Megu's v1 native mod runtime executes **sandboxed, fuel-metered
//! WebAssembly MVP modules** packaged inside `.mmod` or standard
//! Modrinth-uploadable `.jar` archives at `META-INF/megu/mod.wasm`.
//! Unlike raw `cdylib` plugins (Horizon `.hnmod`), a guest module cannot
//! crash or compromise the host:
//!
//! * **Memory isolation** — bounded linear memory pages, every access
//!   bounds-checked, zero `unsafe` in this crate.
//! * **Fuel metering** — every executed op costs exactly one unit;
//!   infinite loops deterministically exhaust the per-call budget and
//!   quarantine the mod instead of hanging the tick loop.
//! * **Capability gating** — host imports check the mod's declared
//!   [`CapabilitySet`]; undeclared calls fail closed.
//! * **Fault isolation** — traps produce a structured [`ModFault`] and
//!   quarantine the single mod; the server never sees a panic.
//!
//! # ABI v1 (`megu_v1`)
//!
//! Guest exports: `megu_abi_version() -> i32` (required, must return `1`),
//! `megu_on_load() -> i32`, `megu_on_tick(tick: i64) -> i32`,
//! `megu_on_block_interact(x, y, z, player: i32) -> i32` and, from
//! contract revision 3, `megu_on_event(hook_id, ctx: i32) -> i32` for lifted
//! event hooks (`0` allow, `1` cancel, `< 0` mod soft error).
//!
//! Host imports (module `env` or `megu_v1`): `host_log(ptr, len)`,
//! `host_get_block(x, y, z) -> i32`, `host_set_block(x, y, z, state) -> i32`,
//! `host_emit_chat(player, ptr, len) -> i32`, plus the canonical-spine
//! imports `megu_section_rev(dim, cx, sy, cz) -> i64`,
//! `megu_chunk_rev(dim, cx, cz) -> i64` and
//! `megu_bump_block(dim, x, y, z) -> i64` delegating to the shared
//! `megu_core::section_rev::SharedSectionRevTable` (wire one in with
//! [`SpineRevHost`]), plus `megu_ui_mark_dirty(layer) -> i32` for
//! capability-gated retained mod-HUD/overlay invalidation. Scoped binary
//! state is available through host_kv_get, host_kv_set and host_kv_delete.
//! Contract revision 3 adds the [`Capability::EntityEvents`]-gated
//! `host_event_get_i32` / `host_event_set_i32` / `host_event_get_f32` /
//! `host_event_set_f32` / `host_event_cancel` and `host_entity_get_health` /
//! `host_entity_set_health` / `host_entity_hurt` imports, with well-known
//! [`EVENT_FIELD_DAMAGE`]-style field ids instead of a hardcoded per-hook
//! content table. See the plugin supervisor for staged reload and watchdog
//! interruption.
//!
//! See `docs/rust-native-mods.md` for the full spec and packaging guide.

#![forbid(unsafe_code)]

mod abi;
mod archive;
mod decode;
mod epoch;
mod error;
mod exec;
mod kv;
mod module;
mod validate;
mod wasm_mod;

/// Isolated plugin lifecycle, watchdog and persistent state.
pub mod supervisor;

/// Binary-encoder helpers for assembling real `.wasm`/`.zip` fixtures in
/// tests — no external toolchain needed.
#[doc(hidden)]
pub mod testutil;

pub use abi::{
    capability_for_import, Capability, CapabilitySet, MeguHost, SpineRevHost, ABI_VERSION,
    EVENT_FIELD_CANCELLED, EVENT_FIELD_DAMAGE, EVENT_FIELD_ENERGY_STORED,
    EVENT_FIELD_ENTITY_HANDLE, EVENT_FIELD_FLUID_AMOUNT, EVENT_FIELD_GAME_TIME,
    EVENT_FIELD_ITEM_COUNT, EVENT_FIELD_PLAYER_HANDLE, EVENT_FIELD_X, EVENT_FIELD_Y, EVENT_FIELD_Z,
    EVENT_HOOK_CONTRACT_REV, EVENT_RESULT_ALLOW, EVENT_RESULT_CANCEL, EXPORT_ABI_VERSION,
    EXPORT_ON_BLOCK_INTERACT, EXPORT_ON_EVENT, EXPORT_ON_LOAD, EXPORT_ON_TICK, IMPORT_BUMP_BLOCK,
    IMPORT_CHUNK_REV, IMPORT_EMIT_CHAT, IMPORT_ENTITY_GET_HEALTH, IMPORT_ENTITY_HURT,
    IMPORT_ENTITY_SET_HEALTH, IMPORT_EVENT_CANCEL, IMPORT_EVENT_GET_F32, IMPORT_EVENT_GET_I32,
    IMPORT_EVENT_SET_F32, IMPORT_EVENT_SET_I32, IMPORT_GET_BLOCK, IMPORT_KV_DELETE, IMPORT_KV_GET,
    IMPORT_KV_SET, IMPORT_LOG, IMPORT_MODULES, IMPORT_SECTION_REV, IMPORT_SET_BLOCK,
    IMPORT_UI_MARK_DIRTY, MANIFEST_ENTRY, MOD_WASM_ENTRY, STATUS_OK,
};
pub use archive::{inspect_archive, ArchiveMod};
pub use error::{LoadError, ModFault, Trap};
pub use module::{ValType, Value};
pub use supervisor::{
    decode_kv_snapshot, encode_kv_snapshot, EpochGuard, KvError, PluginConfig, PluginEventOutcome,
    PluginKvLimits, PluginKvStore, PluginSupervisor, PluginTickOutcome, ReloadError, ReloadReceipt,
    SupervisorEventReport, SupervisorTickReport, TransactionalKvStore,
};
pub use wasm_mod::{ModConfig, WasmMod};
