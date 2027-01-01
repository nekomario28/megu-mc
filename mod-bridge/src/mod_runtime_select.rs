// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pure mod-runtime selection policy (`MEGU_MOD_RUNTIME`: `auto` | `jvm` | `wasm` | `hybrid`)
//! and Per-Mod Hybrid Tiering planner.

/// `MEGU_MOD_RUNTIME` as the operator spelled it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModRuntimeChoice {
    Auto,
    Jvm,
    Wasm,
    Hybrid,
}

impl ModRuntimeChoice {
    /// The spelling this choice was requested with, for the boot log.
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Jvm => "jvm",
            Self::Wasm => "wasm",
            Self::Hybrid => "hybrid",
        }
    }
}

/// The runtime this boot will actually run. `None` is a legitimate answer: a
/// build with neither runtime armed still serves vanilla worlds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModRuntime {
    Jvm,
    Wasm,
    /// Per-Mod Hybrid mode: native-substrate & lifted WASM mods execute without
    /// JVM overhead while only unliftable complex mods run in an isolated JVM,
    /// interoperating through `ModSpineHost` and `BlockCapabilityBus`.
    Hybrid,
    None,
}

impl ModRuntime {
    pub fn label(self) -> &'static str {
        match self {
            Self::Jvm => "jvm",
            Self::Wasm => "wasm",
            Self::Hybrid => "hybrid",
            Self::None => "none",
        }
    }
}

/// Parse the selector. Only the documented spellings are accepted: a typo is a
/// refused boot rather than a silent `auto`.
pub fn parse_mod_runtime_choice(raw: Option<&str>) -> Result<ModRuntimeChoice, String> {
    let Some(raw) = raw else {
        return Ok(ModRuntimeChoice::Auto);
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "auto" => Ok(ModRuntimeChoice::Auto),
        "jvm" => Ok(ModRuntimeChoice::Jvm),
        "wasm" => Ok(ModRuntimeChoice::Wasm),
        "hybrid" => Ok(ModRuntimeChoice::Hybrid),
        other => Err(format!(
            "MEGU_MOD_RUNTIME={other} is not a mod runtime; use auto, jvm, wasm or hybrid"
        )),
    }
}

/// The selector as the environment states it.
pub fn mod_runtime_choice() -> Result<ModRuntimeChoice, String> {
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
pub fn resolve_mod_runtime(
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
        ModRuntimeChoice::Hybrid => {
            if wasm_built && java.is_some() {
                Ok(ModRuntime::Hybrid)
            } else if wasm_built {
                Ok(ModRuntime::Wasm)
            } else if java.is_some() {
                Ok(ModRuntime::Jvm)
            } else {
                Err(
                    "MEGU_MOD_RUNTIME=hybrid needs --features mod-suite and/or an armed loader classpath"
                        .to_string(),
                )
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
pub fn mod_runtime_reason(runtime: ModRuntime, java: Option<&str>, wasm_built: bool) -> String {
    match (runtime, java) {
        (ModRuntime::Jvm, Some(loader)) => {
            format!("{loader} classpath armed; tier-2 wasm disabled")
        }
        (ModRuntime::Hybrid, Some(loader)) => {
            format!("per-mod hybrid: native/wasm + isolated {loader} JVM via ModSpineHost")
        }
        (ModRuntime::Hybrid, None) => "per-mod hybrid: native/wasm only".to_string(),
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

/// Whether the zero-JVM Tier-2 bridge owns this boot's mods.
///
/// Only an explicit `Wasm` decision arms the bridge. The embedded JVM runs the
/// mod's own bytecode, so it owns every mod when it is selected and a lifted
/// hook beside it would execute one JAR in two engines. `live_mod_suite_boot`
/// and `main`'s `wasm_host_bridge::boot` arm both read this predicate, which is
/// what keeps them from drifting apart.
#[cfg(feature = "mod-suite")]
pub fn mod_runtime_wasm_owns_mods(runtime: ModRuntime) -> bool {
    matches!(runtime, ModRuntime::Wasm | ModRuntime::Hybrid)
}

/// Execution lane assigned independently to each mod in Per-Mod Hybrid Tiering.
/// Every mod is assigned to **exactly one** lane — a JAR never executes in two
/// runtimes simultaneously.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModExecutionLane {
    /// Engine-replacement perf/render mod superseded by Megu native subsystems.
    SupersededNative,
    /// Pure data / declarative machine / `mod-offload` native parallel substrate.
    NativeSubstrate,
    /// Safely lifted `.class` / Mixin running in fuel-metered Zero-JVM WASM.
    WasmZeroJvm,
    /// Complex unliftable mod isolated inside the embedded JVM, interoperating
    /// with Native/WASM mods through `ModSpineHost` and `BlockCapabilityBus`.
    JvmIsolated,
    /// Cannot execute safely in the current host configuration (reported explicitly).
    Unsupported,
}

/// Capability facts describing one discovered mod for per-mod lane assignment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModTierInput {
    pub mod_id: String,
    pub superseded_by_native: bool,
    pub native_substrate_eligible: bool,
    pub wasm_liftable: bool,
    pub requires_jvm: bool,
}

/// One deterministic per-mod routing decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModTierAssignment {
    pub mod_id: String,
    pub lane: ModExecutionLane,
    pub reason: &'static str,
}

/// Complete per-mod execution plan for a mixed modpack.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PerModTierPlan {
    pub assignments: Vec<ModTierAssignment>,
}

impl PerModTierPlan {
    pub fn lane_of(&self, mod_id: &str) -> Option<ModExecutionLane> {
        self.assignments
            .iter()
            .find(|a| a.mod_id == mod_id)
            .map(|a| a.lane)
    }

    /// True iff every input mod appears at most once (zero double-execution).
    pub fn has_unique_ownership(&self) -> bool {
        let mut seen = std::collections::BTreeSet::new();
        self.assignments.iter().all(|a| seen.insert(a.mod_id.as_str()))
    }
}

/// Assign each mod independently to its fastest safe execution lane:
/// `SupersededNative` > `NativeSubstrate` > `WasmZeroJvm` > `JvmIsolated`.
pub fn plan_per_mod_hybrid_tiers(
    mods: &[ModTierInput],
    jvm_available: bool,
    wasm_built: bool,
) -> PerModTierPlan {
    let mut assignments = Vec::with_capacity(mods.len());
    let mut seen = std::collections::BTreeSet::new();
    for m in mods {
        if !seen.insert(m.mod_id.as_str()) {
            continue;
        }
        let (lane, reason) = if m.superseded_by_native {
            (
                ModExecutionLane::SupersededNative,
                "superseded by native megu engine subsystem",
            )
        } else if m.native_substrate_eligible && !m.requires_jvm && !m.wasm_liftable {
            (
                ModExecutionLane::NativeSubstrate,
                "pure data/declarative substrate on mod-offload (0 JVM, 0 WASM)",
            )
        } else if m.wasm_liftable && !m.requires_jvm && wasm_built {
            (
                ModExecutionLane::WasmZeroJvm,
                "lifted safe bytecode/mixin on zero-JVM WASM supervisor",
            )
        } else if m.native_substrate_eligible && !m.requires_jvm {
            (
                ModExecutionLane::NativeSubstrate,
                "declarative substrate fallback without WASM runtime",
            )
        } else if jvm_available {
            (
                ModExecutionLane::JvmIsolated,
                "isolated JVM lane bridged via ModSpineHost + BlockCapabilityBus",
            )
        } else {
            (
                ModExecutionLane::Unsupported,
                "requires JVM lane but no loader classpath is armed",
            )
        };
        assignments.push(ModTierAssignment {
            mod_id: m.mod_id.clone(),
            lane,
            reason,
        });
    }
    PerModTierPlan { assignments }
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
        assert_eq!(
            parse_mod_runtime_choice(Some("HYBRID")),
            Ok(ModRuntimeChoice::Hybrid)
        );
        let error = parse_mod_runtime_choice(Some("jave")).unwrap_err();
        assert!(error.contains("jave"), "{error}");
        assert!(error.contains("auto, jvm, wasm or hybrid"), "{error}");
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
        assert_eq!(
            resolve_mod_runtime(ModRuntimeChoice::Wasm, Some("neoforge"), true),
            Ok(ModRuntime::Wasm)
        );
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
        assert!(!mod_runtime_wasm_owns_mods(ModRuntime::Jvm));
        assert!(mod_runtime_wasm_owns_mods(ModRuntime::Wasm));
        assert!(!mod_runtime_wasm_owns_mods(ModRuntime::None));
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

    #[test]
    fn hybrid_tiering_routes_each_mod_to_fastest_safe_lane_with_unique_ownership() {
        assert_eq!(
            resolve_mod_runtime(ModRuntimeChoice::Hybrid, Some("neoforge"), true),
            Ok(ModRuntime::Hybrid)
        );
        let pack = vec![
            ModTierInput {
                mod_id: "synth_perf".into(),
                superseded_by_native: true,
                native_substrate_eligible: false,
                wasm_liftable: false,
                requires_jvm: true,
            },
            ModTierInput {
                mod_id: "synth_alpha".into(),
                superseded_by_native: false,
                native_substrate_eligible: true,
                wasm_liftable: false,
                requires_jvm: false,
            },
            ModTierInput {
                mod_id: "synth_lifted".into(),
                superseded_by_native: false,
                native_substrate_eligible: false,
                wasm_liftable: true,
                requires_jvm: false,
            },
            ModTierInput {
                mod_id: "synth_complex".into(),
                superseded_by_native: false,
                native_substrate_eligible: false,
                wasm_liftable: false,
                requires_jvm: true,
            },
            // Duplicate mod_id must never double-execute
            ModTierInput {
                mod_id: "synth_alpha".into(),
                superseded_by_native: false,
                native_substrate_eligible: false,
                wasm_liftable: false,
                requires_jvm: true,
            },
        ];
        let plan = plan_per_mod_hybrid_tiers(&pack, true, true);
        assert!(plan.has_unique_ownership());
        assert_eq!(plan.assignments.len(), 4);
        assert_eq!(plan.lane_of("synth_perf"), Some(ModExecutionLane::SupersededNative));
        assert_eq!(plan.lane_of("synth_alpha"), Some(ModExecutionLane::NativeSubstrate));
        assert_eq!(plan.lane_of("synth_lifted"), Some(ModExecutionLane::WasmZeroJvm));
        assert_eq!(plan.lane_of("synth_complex"), Some(ModExecutionLane::JvmIsolated));

        let no_jvm = plan_per_mod_hybrid_tiers(&pack, false, true);
        assert_eq!(no_jvm.lane_of("synth_complex"), Some(ModExecutionLane::Unsupported));
        assert_eq!(no_jvm.lane_of("synth_alpha"), Some(ModExecutionLane::NativeSubstrate));
    }
}
