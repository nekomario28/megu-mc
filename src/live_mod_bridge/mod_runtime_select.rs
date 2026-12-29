// mod_runtime_select.rs — thin host wrapper over `megu_mod_bridge::mod_runtime_select`.
//
// All pure enums, env parsing, decision table, reason formatting, and unit tests
// live in `mod-bridge/src/mod_runtime_select.rs`. Only the process-global cache
// and `landing::armed_adapter()` lookup remain here.
pub(crate) use super::*;

use megu_mod_bridge::mod_runtime_select::{
    mod_runtime_choice, mod_runtime_reason, resolve_mod_runtime, ModRuntime,
};
#[cfg(feature = "mod-suite")]
use megu_mod_bridge::mod_runtime_select::mod_runtime_wasm_owns_mods;

/// Resolve the runtime once per process and log the decision. Every later
/// reader gets the same answer: a boot that flipped runtimes mid-run would
/// execute one JAR in two engines.
fn mod_runtime_selection() -> Result<ModRuntime, String> {
    static DECISION: OnceLock<Result<ModRuntime, String>> = OnceLock::new();
    DECISION
        .get_or_init(|| {
            let choice = mod_runtime_choice()?;
            let java = landing::armed_adapter()?
                .map(|(loader, _classpath)| landing::adapter_name(loader));
            let wasm_built = cfg!(feature = "mod-suite");
            let runtime = resolve_mod_runtime(choice, java, wasm_built)?;
            eprintln!(
                "[mod-runtime] MEGU_MOD_RUNTIME={} -> {} ({})",
                choice.label(),
                runtime.label(),
                mod_runtime_reason(runtime, java, wasm_built)
            );
            Ok(runtime)
        })
        .clone()
}

/// Resolve, log and cache the decision; `Err` is a refused boot.
pub(crate) fn announce_mod_runtime() -> Result<(), String> {
    mod_runtime_selection().map(|_| ())
}

/// Whether this boot runs the embedded Java mod runtime.
pub(crate) fn mod_runtime_wants_jvm() -> bool {
    matches!(mod_runtime_selection(), Ok(ModRuntime::Jvm))
}

/// Whether this boot runs the zero-JVM Tier-2 bridge.
#[cfg(feature = "mod-suite")]
pub(crate) fn mod_runtime_wants_wasm() -> bool {
    matches!(mod_runtime_selection(), Ok(runtime) if mod_runtime_wasm_owns_mods(runtime))
}
