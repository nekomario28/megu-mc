# Rust ネイティブ Mod（WASM ABI v1） / Rust Native Mods (WASM ABI v1)

対象: `wasm-mod-runtime` の **サンドボックス化された WebAssembly レーン**で
Rust ロジックを走らせたい Mod 作者。宣言的なデータ Mod（`megu-mod-bundle.json`）
とは別の lane で、燃料計量・メモリ隔離・ケイパビリティゲート付きの MVP wasm
モジュールを実行します。

Audience: authors who want **real Rust logic** in a Megu mod without native
`.so`/`.dll` risk. The `wasm-mod-runtime` crate executes fuel-metered,
memory-isolated, capability-gated WebAssembly MVP modules — packaged inside a
standard `.mmod` or a Modrinth-uploadable `.jar`.

- ランタイム / runtime: `wasm-mod-runtime/` (package `megu-wasm-mod-runtime` `0.1.0`, pure `std`, zero deps, `#![forbid(unsafe_code)]`)
- ゲスト SDK / guest SDK: `sdk/megu-mod-sdk/src/native_abi.rs`
- 完全な例 / complete example: `sdk/examples/wasm-counter-mod/`
- ABI 定数 / ABI constants: `wasm-mod-runtime/src/abi.rs`

**Version scope:** Megu `v0.1.0-beta.19` (2026-12-23), `LGPL-3.0-or-later`.
Contract revision **3** is the newest revision this runtime can drive
(`EVENT_HOOK_CONTRACT_REV`), and a module negotiates the highest revision among
the symbols it *actually imports* — a rev-1 or rev-2 binary keeps its own lower
revision instead of being forced to the ceiling.

## 1. アーカイブレイアウト / Archive layout

```
my-mod.jar  (or .mmod — any zip container)
├── megu-mod.toml             # manifest; [capabilities] grants live here
└── META-INF/megu/mod.wasm    # wasm32 MVP module (required entry)
```

The runtime reads the archive **in memory** (via `megu-core`'s bounded
`ZipSliceIndex`) — nothing is extracted to disk. Both entries are optional
except `META-INF/megu/mod.wasm`; a missing `megu-mod.toml` simply grants zero
capabilities. An oversized or corrupt entry fails closed at load time.

## 2. ケイパビリティ / Capabilities

```toml
[capabilities]
read_blocks = true
write_blocks = true
chat_broadcast = true
entity_events = true
```

`Capability` は 9 種で、`megu-mod.toml` のキーは次のとおりです（別名は
`Capability::from_manifest_key` が解決します）。

| key | aliases | unlocks |
| --- | --- | --- |
| `read_blocks` | — | `host_get_block`, `megu_section_rev`, `megu_chunk_rev` |
| `write_blocks` | — | `host_set_block`, `megu_bump_block` |
| `chat_broadcast` | `chat` | `host_emit_chat` |
| `entity_events` | `events` | `megu_on_event` と `host_event_*` / `host_entity_*`（contract rev 3） |
| `ui_surface` | `ui_overlay` | `megu_ui_mark_dirty` で `UiLayer::ModHud` / `UiLayer::ModOverlay` を dirty にする |
| `block_registry` | — | ブロックとその canonical spine revision の読み書き（`read_blocks` / `write_blocks` を granted にすると自動で含まれる） |
| `kv_store` | — | `host_kv_get` / `host_kv_set` / `host_kv_delete`（contract rev 2 のトランザクション KV） |
| `register_recipes` | — | 予約（v1 import はまだ無い） |
| `commands` | — | 予約（コマンド登録用） |

The manifest is the **whole** authority: an unknown capability name rejects
the archive, and a `host_*` call without its grant traps with
`capability denied` and quarantines the mod. `host_log` is always allowed.

`register_recipes` と `commands` は予約キーで、宣言しても現行 v1 にそれを消費する
ホスト import はありません。権限だけ広げて何も起きない、という状態を「実装済み」と
読まないでください。

## 3. ABI v1 契約 / ABI v1 contract

Module namespace: imports arrive under `"megu_v1"` (or `"env"`).

### Contract revisions

| rev | adds |
| --- | --- |
| 1 | base `megu_v1` exports and hostcalls (load / tick / block interact / log / get / set / chat / spine revs / ui dirty) |
| 2 | the transactional per-mod KV store (`host_kv_get` / `host_kv_set` / `host_kv_delete`) |
| 3 | lifted event/entity hooks: `megu_on_event` + `host_event_*` / `host_entity_*`, all gated by `entity_events` |

### Guest exports (the runtime binds by name)

| export | signature | required | rev |
| --- | --- | --- | --- |
| `megu_abi_version` | `() -> i32`, must return `1` | yes | 1 |
| `megu_on_load` | `() -> i32` | no | 1 |
| `megu_on_tick` | `(tick: i64) -> i32` | no | 1 |
| `megu_on_block_interact` | `(x, y, z, player_id: i32) -> i32` | no | 1 |
| `megu_on_event` | `(hook_id: i32, ctx_handle: i32) -> i32` | no | 3 |

Any signature mismatch rejects the module at load. Return `0`
(`STATUS_OK`) on success; a nonzero return is a fault. For `megu_on_event`,
return `0` (`EVENT_RESULT_ALLOW`) to let the event continue, `1`
(`EVENT_RESULT_CANCEL`) to cancel it, or a negative value for a mod soft error;
a missing export is a no-op returning `0`. `ctx_handle` is the opaque handle the
host passed in — never a guest-chosen pointer.

### Host imports (capability-gated)

| import | signature | capability | rev |
| --- | --- | --- | --- |
| `host_log` | `(ptr: i32, len: i32) -> ()` | — (ungated) | 1 |
| `host_get_block` | `(x, y, z: i32) -> i32` | `read_blocks` | 1 |
| `host_set_block` | `(x, y, z, state: i32) -> i32` | `write_blocks` | 1 |
| `host_emit_chat` | `(player, ptr, len: i32) -> i32` | `chat_broadcast` | 1 |
| `megu_section_rev` | `(dim: u32, cx, sy, cz: i32) -> u64` | `read_blocks` | 1 |
| `megu_chunk_rev` | `(dim: u32, cx, cz: i32) -> u64` | `read_blocks` | 1 |
| `megu_bump_block` | `(dim: u32, x, y, z: i32) -> u64` | `write_blocks` | 1 |
| `megu_ui_mark_dirty` | `(layer: u32) -> i32` | `ui_surface` | 1 |
| `host_kv_get` | `(key_ptr, key_len, out_ptr, out_capacity: i32) -> i32` | `kv_store` | 2 |
| `host_kv_set` | `(key_ptr, key_len, value_ptr, value_len: i32) -> i32` | `kv_store` | 2 |
| `host_kv_delete` | `(key_ptr, key_len: i32) -> i32` | `kv_store` | 2 |
| `host_event_get_i32` | `(ctx: i32, field_id: i32) -> i32` | `entity_events` | 3 |
| `host_event_set_i32` | `(ctx: i32, field_id: i32, value: i32) -> i32` | `entity_events` | 3 |
| `host_event_get_f32` | `(ctx: i32, field_id: i32) -> f32` | `entity_events` | 3 |
| `host_event_set_f32` | `(ctx: i32, field_id: i32, value: f32) -> i32` | `entity_events` | 3 |
| `host_event_cancel` | `(ctx: i32) -> i32` | `entity_events` | 3 |
| `host_entity_get_health` | `(entity_handle: i32) -> f32` | `entity_events` | 3 |
| `host_entity_set_health` | `(entity_handle: i32, health: f32) -> i32` | `entity_events` | 3 |
| `host_entity_hurt` | `(entity_handle: i32, amount: f32) -> i32` | `entity_events` | 3 |

`host_kv_get` returns `-1` for a missing key, otherwise the value length, and
copies the value into guest memory only when `out_capacity` is sufficient;
`host_kv_set` returns `0` on success and traps the caller past a store limit;
`host_kv_delete` returns `1` when a key was removed and `0` when it was absent.
`megu_ui_mark_dirty` accepts only `UiLayer::ModHud` (`5`) and
`UiLayer::ModOverlay` (`6`).

`ptr`/`len` read a UTF-8 string from the guest's own linear memory — host
pointers can never escape in either direction.

### Event-context field ids

A lifted hook asks the host for a field **by number**, so the guest stays free
of any block/entity/item table (the same data-driven rule the rest of the tree
follows):

| id | field | type |
| --- | --- | --- |
| 1 | `EVENT_FIELD_DAMAGE` | `f32` |
| 2 | `EVENT_FIELD_X` | `f32` |
| 3 | `EVENT_FIELD_Y` | `f32` |
| 4 | `EVENT_FIELD_Z` | `f32` |
| 5 | `EVENT_FIELD_ENTITY_HANDLE` | `i32` |
| 6 | `EVENT_FIELD_PLAYER_HANDLE` | `i32` |
| 7 | `EVENT_FIELD_CANCELLED` | `i32` |
| 8 | `EVENT_FIELD_ITEM_COUNT` | `i32` |
| 9 | `EVENT_FIELD_GAME_TIME` | `i32` |
| 10 | `EVENT_FIELD_ENERGY_STORED` | `i32` |
| 11 | `EVENT_FIELD_FLUID_AMOUNT` | `i32` |

`ptr`/`len` read a UTF-8 string from the guest's own linear memory — host
pointers can never escape in either direction.

The three `megu_*_rev`/`megu_bump_block` imports are the **generic mod
spine**: they delegate to the same canonical
`megu_core::section_rev::SharedSectionRevTable` every other mod lane
(Fabric bridge, NeoForge bridge, datapack, mod-offload) observes, via the
host's `MeguHost::spine_*` hooks (`SpineRevHost` wires a shared table in).
`dim` is a canonical `DimIndex` (`0` overworld, `1` nether, `2` end, `3+`
modded dimensions assigned by `ModDimRegistry`), `sy` is a full `i32`
section index (`block_y >> 4`), and `megu_bump_block` returns the edited
section's new revision — border edits also bump the adjacent sections
other mods watch. A host with no spine attached reads `0` and treats a
bump as a no-op.

## 4. 実行時の保証 / Runtime guarantees

- **Fuel**: every guest entry point runs under its own instruction budget
  (`ModConfig::{fuel_on_load, fuel_per_tick, fuel_per_event}`); an infinite
  loop exhausts fuel and traps in microseconds — it can never stall server
  TPS.
- **Memory**: linear memory is capped (`max_mem_pages`); out-of-bounds
  loads/stores trap.
- **Quarantine**: any trap, fuel exhaustion, or capability denial flips the
  mod's `ModFault` latch; subsequent ticks short-circuit. Other mods and the
  host process are unaffected — no panic, no UB, zero `unsafe` in the runtime.
- **MVP only**: `i32`/`i64`/`f32`/`f64`, structured control flow, locals,
  globals, linear memory, `call`/`call_indirect`. Threads, SIMD, GC,
  exceptions, and multi-memory are rejected by the validator.

## 5. Rust ゲストを書く / Writing a Rust guest

```rust
#![deny(unsafe_code)]
use megu_mod_sdk::native_abi::{self, MeguMod, STATUS_OK};

#[derive(Default)]
pub struct MyMod { ticks: u64 }

impl MeguMod for MyMod {
    fn on_tick(&mut self, tick: i64) -> i32 {
        self.ticks += 1;
        if self.ticks % 20 == 0 {
            native_abi::set_block(0, 64, 0, 7); // needs write_blocks
        }
        STATUS_OK
    }
}

megu_mod_sdk::megu_native_mod!(MyMod); // stamps the four exports
```

```sh
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown   # crate-type = "cdylib"
```

Host calls compile to the `megu_v1` imports on wasm32 and route through a
thread-local `HostBackend` mock on native targets — mod logic is unit-testable
without a wasm engine. Full walkthrough:
[sdk/examples/wasm-counter-mod/README.md](../sdk/examples/wasm-counter-mod/README.md).

### Where the guest SDK stops and the raw ABI begins

`megu_native_mod!` stamps **four** exports (`megu_abi_version`, `megu_on_load`,
`megu_on_tick`, `megu_on_block_interact`) and `native_abi` wraps the rev-1
hostcalls (`log`, `get_block`, `set_block`, `emit_chat`, `section_rev`,
`chunk_rev`, `bump_block`, `ui_mark_dirty`). The `MeguMod` trait has exactly
three optional methods.

That means the **runtime** supports contract rev 3 while the Rust **guest SDK is
still rev 1**: there is no `on_event` hook in `MeguMod`, and no `host_kv_*` /
`host_event_*` / `host_entity_*` wrappers. A guest that wants lifted event hooks
or the KV store today must export `megu_on_event` and declare the imports itself
(the names and signatures in §3 are the contract), then grant
`entity_events` / `kv_store` in `megu-mod.toml`. Do not claim SDK support for
those surfaces until `native_abi.rs` grows them.


## 6. 設計上の非目標 / Non-goals

- No filesystem, network, or host-pointer access — there is no WASI surface.
- No Java-loader interop; the wasm lane is Megu-native.
- `megu_mod_dev.py pack` does not yet emit `META-INF/megu/mod.wasm` — zip it
  manually or via CI until tooling catches up.
