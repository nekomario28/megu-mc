// mod_runtime_select.rs — which mod runtime owns this boot, decided once.
//
// Two runtimes can execute mod code, and before this file both armed
// independently of each other, so one JAR could run twice and an operator had
// no way to say which runtime a mod gets:
//
//  * **`jvm`** — the embedded Java owner (`landing` + `java_compat`, the
//    `neoforge-events` / `fabric-probe` adapters). It runs the mod's own
//    bytecode against re-implemented loader APIs, so it is the more faithful
//    runtime of the two. Armed by a classpath variable
//    (`MEGU_NEOFORGE_CLASSPATH` / `MEGU_FABRIC_CLASSPATH`) on a build that
//    compiled the matching adapter.
//  * **`wasm`** — the zero-JVM Tier-2 bridge (`wasm_host_bridge`), which lifts
//    `@SubscribeEvent` handlers to `.wasm` hooks behind the rev-3 host ABI
//    (`megu_on_event`). Armed whenever `mod-suite` is built and a mods
//    directory holds archives.
//
// `MEGU_MOD_RUNTIME` (`auto` | `jvm` | `wasm`) is the one selection knob. The
// precedence is:
//
//   1. An explicit `jvm` or `wasm` wins outright. A request this build cannot
//      serve is a refused boot (exit 2), never a silent downgrade to the other
//      runtime.
//   2. `auto` — the default — runs the embedded JVM when a loader classpath is
//      armed, because that runtime executes more of the mod than a lifted hook
//      can; otherwise it runs the Tier-2 wasm bridge; with neither it runs no
//      mod runtime at all.
//
// The decision is logged once as `[mod-runtime] …` so the boot log states which
// runtime a mod got and why. The boot path asks `mod_runtime_wants_jvm` /
// `mod_runtime_wants_wasm` instead of re-testing the individual
// preconditions, which is what keeps the two arms from drifting apart again.
pub(crate) use super::*;
/// `MEGU_MOD_RUNTIME` as the operator spelled it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModRuntimeChoice {
    Auto,
    Jvm,
    Wasm,
}

impl ModRuntimeChoice {
    /// The spelling this choice was requested with, for the boot log.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Jvm => "jvm",
            Self::Wasm => "wasm",
        }
    }
}

/// The runtime this boot will actually run. `None` is a legitimate answer: a
/// build with neither runtime armed still serves vanilla worlds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModRuntime {
    Jvm,
    Wasm,
    None,
}

impl ModRuntime {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Jvm => "jvm",
            Self::Wasm => "wasm",
            Self::None => "none",
        }
    }
}

/// Parse the selector. Only the three documented spellings are accepted: a typo
/// is a refused boot rather than a silent `auto`, because the whole point of the
/// variable is that the operator's choice is honored.
fn parse_mod_runtime_choice(raw: Option<&str>) -> Result<ModRuntimeChoice, String> {
    let Some(raw) = raw else {
        return Ok(ModRuntimeChoice::Auto);
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "auto" => Ok(ModRuntimeChoice::Auto),
        "jvm" => Ok(ModRuntimeChoice::Jvm),
        "wasm" => Ok(ModRuntimeChoice::Wasm),
        other => Err(format!(
            "MEGU_MOD_RUNTIME={other} is not a mod runtime; use auto, jvm or wasm"
        )),
    }
}

/// The selector as the environment states it.
fn mod_runtime_choice() -> Result<ModRuntimeChoice, String> {
    let Some(raw) = std::env::var_os("MEGU_MOD_RUNTIME") else {
        return Ok(ModRuntimeChoice::Auto);
    };
    let Some(raw) = raw.to_str() else {
        return Err("MEGU_MOD_RUNTIME is not valid UTF-8; use auto, jvm or wasm".to_string());
    };
    parse_mod_runtime_choice(Some(raw))
}

/// The decision table itself, with every input passed in, so the precedence is
/// provable without touching the process environment.
///
/// `java` is the loader adapter a classpath names, when this build can serve it.
/// `wasm_built` says whether this build carries the Tier-2 bridge at all.
fn resolve_mod_runtime(
    choice: ModRuntimeChoice,
    java: Option<&str>,
    wasm_built: bool,
) -> Result<ModRuntime, String> {
    match choice {
        ModRuntimeChoice::Jvm => match java {
            Some(_) => Ok(ModRuntime::Jvm),
            None => Err(
                "MEGU_MOD_RUNTIME=jvm needs an armed loader adapter: set \
                 MEGU_NEOFORGE_CLASSPATH (or MEGU_FABRIC_CLASSPATH) and build with \
                 --features neoforge-events (or fabric-probe)"
                    .to_string(),
            ),
        },
        ModRuntimeChoice::Wasm => {
            if wasm_built {
                Ok(ModRuntime::Wasm)
            } else {
                Err("MEGU_MOD_RUNTIME=wasm needs a build with --features mod-suite".to_string())
            }
        }
        ModRuntimeChoice::Auto => {
            if java.is_some() {
                Ok(ModRuntime::Jvm)
            } else if wasm_built {
                Ok(ModRuntime::Wasm)
            } else {
                Ok(ModRuntime::None)
            }
        }
    }
}

/// The one-line reason that rides beside the decision in the boot log.
fn mod_runtime_reason(runtime: ModRuntime, java: Option<&str>, wasm_built: bool) -> String {
    match (runtime, java) {
        (ModRuntime::Jvm, Some(loader)) => {
            format!("{loader} classpath armed; tier-2 wasm disabled")
        }
        (ModRuntime::Wasm, Some(loader)) => {
            format!("{loader} classpath armed but overridden; JVM not booted")
        }
        (ModRuntime::Wasm, None) => "no loader classpath armed".to_string(),
        (ModRuntime::None, _) if wasm_built => "no loader classpath armed".to_string(),
        (ModRuntime::None, _) => {
            "no loader classpath and this build has no tier-2 runtime".to_string()
        }
        (ModRuntime::Jvm, None) => "loader classpath armed".to_string(),
    }
}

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

/// Whether the zero-JVM Tier-2 bridge owns this boot's mods.
///
/// Only an explicit `Wasm` decision arms the bridge. The embedded JVM runs the
/// mod's own bytecode, so it owns every mod when it is selected and a lifted
/// hook beside it would execute one JAR in two engines. `live_mod_suite_boot`
/// and `main`'s `wasm_host_bridge::boot` arm both read this predicate, which is
/// what keeps them from drifting apart.
#[cfg(feature = "mod-suite")]
fn mod_runtime_wasm_owns_mods(runtime: ModRuntime) -> bool {
    matches!(runtime, ModRuntime::Wasm)
}

/// Whether this boot runs the zero-JVM Tier-2 bridge.
#[cfg(feature = "mod-suite")]
pub(crate) fn mod_runtime_wants_wasm() -> bool {
    matches!(mod_runtime_selection(), Ok(runtime) if mod_runtime_wasm_owns_mods(runtime))
}

#[cfg(test)]
mod mod_runtime_select_tests {
    use super::*;

    #[test]
    fn only_the_documented_spellings_are_accepted() {
        assert_eq!(
            parse_mod_runtime_choice(None),
            Ok(ModRuntimeChoice::Auto),
            "an unset variable means auto"
        );
        assert_eq!(
            parse_mod_runtime_choice(Some("  ")),
            Ok(ModRuntimeChoice::Auto)
        );
        assert_eq!(
            parse_mod_runtime_choice(Some("AUTO")),
            Ok(ModRuntimeChoice::Auto)
        );
        assert_eq!(
            parse_mod_runtime_choice(Some(" Jvm ")),
            Ok(ModRuntimeChoice::Jvm)
        );
        assert_eq!(
            parse_mod_runtime_choice(Some("wasm")),
            Ok(ModRuntimeChoice::Wasm)
        );
        // A typo must be a refused boot, not a silent auto.
        let error = parse_mod_runtime_choice(Some("jave")).unwrap_err();
        assert!(error.contains("jave"), "{error}");
        assert!(error.contains("auto, jvm or wasm"), "{error}");
    }

    #[test]
    fn auto_prefers_the_embedded_jvm_then_falls_back_to_wasm() {
        assert_eq!(
            resolve_mod_runtime(ModRuntimeChoice::Auto, Some("neoforge"), true),
            Ok(ModRuntime::Jvm),
            "an armed classpath means the JVM owns every mod"
        );
        assert_eq!(
            resolve_mod_runtime(ModRuntimeChoice::Auto, None, true),
            Ok(ModRuntime::Wasm)
        );
        assert_eq!(
            resolve_mod_runtime(ModRuntimeChoice::Auto, None, false),
            Ok(ModRuntime::None),
            "neither runtime armed is a vanilla-capable boot, not an error"
        );
    }

    #[test]
    fn an_explicit_choice_overrides_the_other_runtime() {
        // Forced wasm with a classpath armed: the JVM stays down.
        assert_eq!(
            resolve_mod_runtime(ModRuntimeChoice::Wasm, Some("neoforge"), true),
            Ok(ModRuntime::Wasm)
        );
        // Forced jvm with a classpath armed: the wasm bridge stays down.
        assert_eq!(
            resolve_mod_runtime(ModRuntimeChoice::Jvm, Some("fabric"), true),
            Ok(ModRuntime::Jvm)
        );
    }

    #[test]
    fn a_request_this_build_or_environment_cannot_serve_is_refused() {
        let jvm = resolve_mod_runtime(ModRuntimeChoice::Jvm, None, true).unwrap_err();
        assert!(jvm.contains("MEGU_NEOFORGE_CLASSPATH"), "{jvm}");
        let wasm = resolve_mod_runtime(ModRuntimeChoice::Wasm, None, false).unwrap_err();
        assert!(wasm.contains("mod-suite"), "{wasm}");
    }

    #[test]
    #[cfg(feature = "mod-suite")]
    fn only_the_tier_two_runtime_owns_the_bridge_boot() {
        // `live_mod_suite_boot` returns on this predicate before it scans, adapts,
        // lifts or arms anything, so `Jvm` here means one JAR never runs twice.
        assert!(
            !mod_runtime_wasm_owns_mods(ModRuntime::Jvm),
            "MEGU_MOD_RUNTIME=jvm must keep live_mod_suite_boot inert"
        );
        assert!(mod_runtime_wasm_owns_mods(ModRuntime::Wasm));
        assert!(
            !mod_runtime_wasm_owns_mods(ModRuntime::None),
            "no runtime selected means no bridge either"
        );
        // The predicate reads the same decision table the boot log names: an
        // armed classpath under `auto` hands the mods to the JVM, not the bridge.
        assert!(!mod_runtime_wasm_owns_mods(
            resolve_mod_runtime(ModRuntimeChoice::Jvm, Some("neoforge"), true).unwrap()
        ));
        assert!(!mod_runtime_wasm_owns_mods(
            resolve_mod_runtime(ModRuntimeChoice::Auto, Some("neoforge"), true).unwrap()
        ));
        assert!(mod_runtime_wasm_owns_mods(
            resolve_mod_runtime(ModRuntimeChoice::Auto, None, true).unwrap()
        ));
        assert!(mod_runtime_wasm_owns_mods(
            resolve_mod_runtime(ModRuntimeChoice::Wasm, Some("fabric"), true).unwrap()
        ));
    }

    #[test]
    fn the_boot_log_names_the_runtime_and_why() {
        assert_eq!(
            mod_runtime_reason(ModRuntime::Jvm, Some("neoforge"), true),
            "neoforge classpath armed; tier-2 wasm disabled"
        );
        assert_eq!(
            mod_runtime_reason(ModRuntime::Wasm, Some("fabric"), true),
            "fabric classpath armed but overridden; JVM not booted"
        );
        assert_eq!(
            mod_runtime_reason(ModRuntime::Wasm, None, true),
            "no loader classpath armed"
        );
        assert_eq!(
            mod_runtime_reason(ModRuntime::None, None, false),
            "no loader classpath and this build has no tier-2 runtime"
        );
    }
}
