// SPDX-License-Identifier: LGPL-3.0-or-later
//! Extracted shim class surfaces — the event and cancellability data path that turns loader
//! JSON into resolvable host-call facts, with provenance recorded.

use super::*;

// Extracted shim surfaces — the event & cancellability data path
// ---------------------------------------------------------------------------
//
// Owner of the *fact*: `compat/neoforge-events/shim-surface.json` and
// `compat/fabric-probe/shim-surface.json`, both produced by the loader probes
// and both already consumed by `tools/mod_tier_classifier.py`,
// `tools/shimcheck.py` and `compat/*/fabric_shimcheck.py`.
// Owner of the *use*: this module's event accessor / cancellability
// resolution.
//
// Before this data path the same facts were eight hand-written `const` arrays
// here (~40 class names), and the cancellability array had drifted: it
// declared `ServerTickEvent$Pre/$Post`, `RegisterCommandsEvent` and both
// `LivingDamageEvent` subclasses as `ICancellableEvent` implementors, so
// `event.setCanceled(true)` on a tick event verified and was then silently
// dropped at run time. The surface carries the truth per class (a class is
// cancellable exactly when javap shows `setCanceled(Z)V` + `isCanceled()Z`),
// so the loader is now the only source.
//
// The embedded copies are the compile-time `include_str!` bytes, used only
// when the checked-in files cannot be read (an isolated test checkout), and
// that fallback is logged — never silent.

/// Backing level of a class entry in `shim-surface.json` (or a local generated
/// overlay). Only backed entries grant executable/constructible permissions;
/// `SignatureOnlyUnbacked` supplies static inheritance metadata for
/// `checkcast`/`instanceof` while staying strictly fail-closed for calls and
/// allocations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShimBacking {
    /// Hand-wired core boundary backed directly by Megu's Rust engine.
    #[default]
    BackedCore,
    /// Auto-generated pure value/enum/record/DTO class with deterministic behavior.
    GeneratedPure,
    /// Bytecode-verified transitive pure closure over Vanilla/NeoForge/runtime stdlibs.
    BytecodeVerifiedPure,
    /// Auto-generated thin delegating facade wired onto a `BackedCore` seam.
    GeneratedDelegating,
    /// Extracted vanilla/NeoForge signature & hierarchy only — unbacked at runtime.
    SignatureOnlyUnbacked,
}

impl ShimBacking {
    /// `true` when this entry carries executable/constructible runtime backing.
    pub fn is_backed(self) -> bool {
        !matches!(self, Self::SignatureOnlyUnbacked)
    }

    pub(super) fn precedence(self) -> u8 {
        match self {
            Self::SignatureOnlyUnbacked => 0,
            Self::BytecodeVerifiedPure => 1,
            Self::GeneratedPure => 2,
            Self::GeneratedDelegating => 3,
            Self::BackedCore => 4,
        }
    }

    pub(super) fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "backed_core" => Ok(Self::BackedCore),
            "generated_pure" => Ok(Self::GeneratedPure),
            "bytecode_verified_pure" => Ok(Self::BytecodeVerifiedPure),
            "generated_delegating" => Ok(Self::GeneratedDelegating),
            "signature_only_unbacked" => Ok(Self::SignatureOnlyUnbacked),
            other => Err(format!("unknown backing level {other:?}")),
        }
    }
}

/// One class row of a loaded shim surface.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShimClassSurface {
    /// `name(descriptor)` entries, exactly as the probe recorded them.
    pub methods: Vec<String>,
    /// Public/protected `name:descriptor` field entries.
    pub fields: Vec<String>,
    /// Non-public `name:descriptor` field entries that may be read-only widened
    /// by an explicit NeoForge `accesstransformer.cfg` or Fabric `accesswidener`.
    pub at_fields: Vec<String>,
    /// Direct JVM internal superclass name (when known from surface metadata).
    pub super_class: Option<String>,
    /// Directly implemented JVM internal interface names.
    pub interfaces: Vec<String>,
    /// Runtime backing level (`BackedCore` by default for checked-in surfaces).
    pub backing: ShimBacking,
}

impl ShimClassSurface {
    /// `true` when the surface declares `name` with `descriptor`.
    pub fn declares_method(&self, name: &str, descriptor: &str) -> bool {
        self.backing.is_backed()
            && self
                .methods
                .iter()
                .any(|entry| entry == &format!("{name}{descriptor}"))
    }

    /// `true` when the surface declares public/protected field `name:descriptor`.
    pub fn declares_field(&self, name: &str, descriptor: &str) -> bool {
        self.backing.is_backed()
            && self
                .fields
                .iter()
                .any(|entry| entry == &format!("{name}:{descriptor}"))
    }

    /// `true` when the surface declares field `name:descriptor` (public or AT-widenable).
    pub fn declares_any_field(&self, name: &str, descriptor: &str) -> bool {
        self.backing.is_backed()
            && (self
                .fields
                .iter()
                .any(|entry| entry == &format!("{name}:{descriptor}"))
                || self
                    .at_fields
                    .iter()
                    .any(|entry| entry == &format!("{name}:{descriptor}")))
    }

    /// Every `<init>` descriptor the surface declares for this class.
    pub fn ctor_descriptors(&self) -> impl Iterator<Item = &str> {
        let backed = self.backing.is_backed();
        self.methods
            .iter()
            .filter(move |_| backed)
            .filter_map(|entry| entry.strip_prefix("<init>"))
    }
}

/// The merged `compat/*/shim-surface.json` class tables.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShimSurface {
    pub(super) classes: BTreeMap<String, ShimClassSurface>,
}

impl ShimSurface {
    /// The class row for `class`, if the surface declares it.
    pub fn class(&self, class: &str) -> Option<&ShimClassSurface> {
        self.classes.get(class)
    }

    /// Every declared class name.
    pub fn class_names(&self) -> impl Iterator<Item = &str> {
        self.classes.keys().map(String::as_str)
    }

    /// Number of declared classes.
    pub fn len(&self) -> usize {
        self.classes.len()
    }

    /// `true` when no class was loaded at all.
    pub fn is_empty(&self) -> bool {
        self.classes.is_empty()
    }

    /// `true` when `class` is present in the loaded shim surface (regardless of backing tier).
    pub fn contains_class(&self, class: &str) -> bool {
        self.classes.contains_key(class)
    }

    /// `true` when `class` (or any surface ancestor) is backed and declares `name:descriptor`.
    pub fn declares_backed_field(&self, class: &str, name: &str, descriptor: &str) -> bool {
        self.declares_backed_field_inner(class, name, descriptor, false)
    }

    /// `true` when `class` (or any surface ancestor) is backed and declares `name:descriptor`
    /// as either a public/protected field or an AT-widenable (`at_fields`) field.
    pub fn declares_backed_at_field(&self, class: &str, name: &str, descriptor: &str) -> bool {
        self.declares_backed_field_inner(class, name, descriptor, true)
    }

    pub(super) fn declares_backed_field_inner(
        &self,
        class: &str,
        name: &str,
        descriptor: &str,
        allow_at_fields: bool,
    ) -> bool {
        let mut visited: BTreeSet<&str> = BTreeSet::new();
        let mut queue: std::collections::VecDeque<&str> = std::collections::VecDeque::new();
        queue.push_back(class);
        while let Some(cur) = queue.pop_front() {
            if !visited.insert(cur) {
                continue;
            }
            if let Some(row) = self.classes.get(cur) {
                let hit = if allow_at_fields {
                    row.declares_any_field(name, descriptor)
                } else {
                    row.declares_field(name, descriptor)
                };
                if hit {
                    return true;
                }
                if let Some(sup) = row.super_class.as_deref() {
                    if !sup.is_empty() {
                        queue.push_back(sup);
                    }
                }
                for iface in &row.interfaces {
                    queue.push_back(iface.as_str());
                }
            }
        }
        false
    }

    /// `true` when `actual` is assignable to `target` per JVMS §6.5
    /// (`checkcast` / `instanceof`), resolved strictly from loaded surface
    /// inheritance metadata (`super` / `interfaces`) rather than hardcoded
    /// vanilla class tables.
    pub fn is_assignable(&self, actual: &str, target: &str) -> bool {
        self.is_assignable_with_extra(actual, target, None)
    }

    /// Same as [`Self::is_assignable`], additionally incorporating the currently
    /// executing mod class's own `(class_name, super_class)` edge.
    pub fn is_assignable_with_extra(
        &self,
        actual: &str,
        target: &str,
        extra_edge: Option<(&str, Option<&str>)>,
    ) -> bool {
        self.is_assignable_depth(actual, target, extra_edge, 0)
    }

    pub(super) fn is_assignable_depth(
        &self,
        actual: &str,
        target: &str,
        extra_edge: Option<(&str, Option<&str>)>,
        depth: usize,
    ) -> bool {
        if depth > 16 {
            return false;
        }
        if actual == target || target == "java/lang/Object" {
            return true;
        }
        if let Some(actual_elem) = actual.strip_prefix('[') {
            if matches!(target, "java/lang/Cloneable" | "java/io/Serializable") {
                return true;
            }
            let Some(target_elem) = target.strip_prefix('[') else {
                return false;
            };
            if actual_elem.starts_with('[') && target_elem.starts_with('[') {
                return self.is_assignable_depth(actual_elem, target_elem, extra_edge, depth + 1);
            }
            if let (Some(a_cls), Some(t_cls)) = (
                actual_elem
                    .strip_prefix('L')
                    .and_then(|s| s.strip_suffix(';')),
                target_elem
                    .strip_prefix('L')
                    .and_then(|s| s.strip_suffix(';')),
            ) {
                return self.is_assignable_depth(a_cls, t_cls, extra_edge, depth + 1);
            }
            return actual_elem == target_elem;
        }
        if target.starts_with('[') {
            return false;
        }
        // Standard JDK root hierarchy for JVM string literals (`WideValue::Str`)
        // and pure boxed wrappers (`ArenaPayload::Boxed`).
        if actual == "java/lang/String"
            && matches!(
                target,
                "java/io/Serializable"
                    | "java/lang/Comparable"
                    | "java/lang/CharSequence"
                    | "java/lang/constant/Constable"
                    | "java/lang/constant/ConstantDesc"
            )
        {
            return true;
        }
        if matches!(
            actual,
            "java/lang/Byte"
                | "java/lang/Short"
                | "java/lang/Integer"
                | "java/lang/Long"
                | "java/lang/Float"
                | "java/lang/Double"
        ) && matches!(
            target,
            "java/lang/Number" | "java/lang/Comparable" | "java/io/Serializable"
        ) {
            return true;
        }
        if matches!(actual, "java/lang/Boolean" | "java/lang/Character")
            && matches!(target, "java/lang/Comparable" | "java/io/Serializable")
        {
            return true;
        }
        if let Some(sup_chain) = standard_jdk_supertypes(actual) {
            if sup_chain.contains(&target) {
                return true;
            }
        }
        let mut visited: BTreeSet<&str> = BTreeSet::new();
        let mut queue: VecDeque<&str> = VecDeque::new();
        visited.insert(actual);
        queue.push_back(actual);
        while let Some(current) = queue.pop_front() {
            if visited.len() > 64 {
                break;
            }
            if let Some((extra_cls, Some(extra_sup))) = extra_edge {
                if current == extra_cls {
                    if extra_sup == target {
                        return true;
                    }
                    if visited.insert(extra_sup) {
                        queue.push_back(extra_sup);
                    }
                }
            }
            if let Some(row) = self.classes.get(current) {
                if let Some(sup) = row.super_class.as_deref() {
                    if sup == target {
                        return true;
                    }
                    if visited.insert(sup) {
                        queue.push_back(sup);
                    }
                }
                for iface in &row.interfaces {
                    let iface = iface.as_str();
                    if iface == target {
                        return true;
                    }
                    if visited.insert(iface) {
                        queue.push_back(iface);
                    }
                }
            }
        }
        false
    }

    /// `true` when the surface proves `class` implements
    /// `net/neoforged/bus/api/ICancellableEvent`, i.e. javap shows both
    /// `setCanceled(Z)V` and `isCanceled()Z` on it. Every other class —
    /// including the tick, command-registration and living-damage events —
    /// is *not* cancellable, so `setCanceled` on it is rejected at verify
    /// time instead of being accepted and dropped at run time.
    pub fn is_cancellable_event(&self, class: &str) -> bool {
        match self.class(class) {
            Some(row) => {
                row.backing.is_backed()
                    && row.declares_method("setCanceled", "(Z)V")
                    && row.declares_method("isCanceled", "()Z")
            }
            None => false,
        }
    }

    /// `true` when the surface declares an `<init>` for `class` that can
    /// back a hook-local arena value object. `descriptor` narrows the check
    /// to one constructor; `None` accepts any declared `<init>`.
    pub fn arena_constructible(&self, class: &str, descriptor: Option<&str>) -> bool {
        let Some(row) = self.class(class) else {
            return false;
        };
        if !row.backing.is_backed() {
            return false;
        }
        match descriptor {
            Some(descriptor) => row.methods.iter().any(|entry| entry == &format!("<init>{descriptor}")),
            None => row.ctor_descriptors().next().is_some(),
        }
    }

    /// Accessor grants this surface proves: every `(class, name, descriptor)`
    /// whose declaration maps onto a [`HostCallKind`] event accessor, scoped
    /// to the classes the loaders place in their event packages.
    pub fn event_accessor_grants(&self) -> Vec<(String, String, String, HostCallKind)> {
        let mut grants = Vec::new();
        for (class, row) in &self.classes {
            if !row.backing.is_backed() || !is_loader_event_class(class) {
                continue;
            }
            for entry in &row.methods {
                let Some((name, descriptor)) = split_method_entry(entry) else {
                    continue;
                };
                if let Some(kind) = event_accessor_kind(name, descriptor) {
                    grants.push((class.clone(), name.to_string(), descriptor.to_string(), kind));
                }
            }
        }
        grants
    }
}

/// Where the loaded [`ShimSurface`] came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShimSurfaceProvenance {
    /// Read from the checked-in files at run time, so editing the JSON changes
    /// the VM's behaviour without a rebuild.
    Files {
        /// The exact paths that were read.
        paths: Vec<String>,
    },
    /// The checked-in files were unreadable; the compile-time embedded copies
    /// are in use. Logged when it happens.
    EmbeddedFallback {
        /// One message per path that could not be read.
        errors: Vec<String>,
    },
}

impl ShimSurfaceProvenance {
    /// `true` when the surface is the embedded one (degraded, logged).
    pub fn is_embedded_fallback(&self) -> bool {
        matches!(self, Self::EmbeddedFallback { .. })
    }
}

/// A class counts as a loader event when the surface places it in either
/// loader's event package. That is the loaders' own structural convention
/// (`net/neoforged/neoforge/event/**`, `net/fabricmc/fabric/api/event/**`),
/// so no per-class membership list is needed — and it is what keeps
/// `BlockEntity.getLevel()` or `DamageContainer.getNewDamage()` from being
/// blessed as *event* accessors.
pub fn is_loader_event_class(class: &str) -> bool {
    class.contains("/event/")
}

/// Accessor kinds the VM can lower, keyed by the exact
/// `(method name, descriptor)` a loader event declares.
///
/// This is the *algorithmic* half of the mapping (the JVM name/descriptor a
/// host accessor is spelled with); which classes carry each accessor is the
/// surface's data, never a table here.
pub(super) fn event_accessor_kind(name: &str, descriptor: &str) -> Option<HostCallKind> {
    Some(match (name, descriptor) {
        ("getPlayer", "()Lnet/minecraft/world/entity/player/Player;")
        | ("getPlayer", "()Lnet/minecraft/server/level/ServerPlayer;")
        // `PlayerEvent.getEntity()` returns the player: the player-causal
        // events (`PlayerLoggedInEvent`, `PlayerLoggedOutEvent`, ...) declare
        // exactly this descriptor, so it is the same host fact as `getPlayer`.
        | ("getEntity", "()Lnet/minecraft/world/entity/player/Player;") => {
            HostCallKind::EventGetPlayer
        }
        ("getEntity", "()Lnet/minecraft/world/entity/Entity;")
        | ("getEntity", "()Lnet/minecraft/world/entity/LivingEntity;")
        | ("getLivingEntity", "()Lnet/minecraft/world/entity/LivingEntity;") => {
            HostCallKind::EventGetEntity
        }
        ("getLevel", "()Lnet/minecraft/world/level/Level;")
        | ("getLevel", "()Lnet/minecraft/world/level/LevelAccessor;")
        | ("getLevel", "()Lnet/minecraft/server/level/ServerLevel;")
        | ("getWorld", "()Lnet/minecraft/world/level/Level;") => HostCallKind::EventGetLevel,
        ("getPos", "()Lnet/minecraft/core/BlockPos;")
        | ("getBlockPos", "()Lnet/minecraft/core/BlockPos;") => HostCallKind::EventGetPos,
        ("getState", "()Lnet/minecraft/world/level/block/state/BlockState;")
        | ("getBlockState", "()Lnet/minecraft/world/level/block/state/BlockState;") => {
            HostCallKind::EventGetBlockState
        }
        ("getServer", "()Lnet/minecraft/server/MinecraftServer;") => HostCallKind::EventGetServer,
        ("getDispatcher", "()Lcom/mojang/brigadier/CommandDispatcher;") => {
            HostCallKind::EventGetDispatcher
        }
        ("isCanceled", "()Z") | ("isCancelled", "()Z") => HostCallKind::EventIsCanceled,
        ("setCanceled", "(Z)V") | ("setCancelled", "(Z)V") => HostCallKind::EventSetCanceled,
        ("getDamage", "()F") | ("getOriginalDamage", "()F") | ("getNewDamage", "()F") => {
            HostCallKind::EventGetDamage
        }
        ("setDamage", "(F)V") | ("setNewDamage", "(F)V") => HostCallKind::EventSetDamage,
        _ => return None,
    })
}

/// Split one surface method entry (`getPos()Lnet/minecraft/core/BlockPos;`)
/// into its name and descriptor.
pub(super) fn split_method_entry(entry: &str) -> Option<(&str, &str)> {
    let open = entry.find('(')?;
    Some((&entry[..open], &entry[open..]))
}

/// Accessor rows for loader events the checked-in surfaces do **not** carry.
///
/// Debt, named: the NeoForge probe class set
/// (`compat/neoforge-events/java/**` + `dependencies.json`) does not include
/// `PlayerInteractEvent*`, `EntityMultiPlaceEvent`, `LivingDeathEvent`,
/// `EntityJoinLevelEvent`, `LivingDamageEvent$Post`, and it does not model
/// `net/minecraft/server/MinecraftServer` (so `ServerTickEvent.getServer()`
/// has no row). Extending the probe is the fix; until then these rows are the
/// declared, counted exception rather than a silent second table. Every row
/// below is `javap`-verified against `neoforge-21.1.172-universal.jar`; a row
/// whose method the class does not declare would show up as a
/// `SignatureMismatch` in `tests/` (the `shim_surface_gap_rows_are_declared`
/// test pins the count so an addition is a review event).
pub(super) const SURFACE_GAP_EVENT_ROWS: &[(&str, &str, &str, HostCallKind)] = &[
    // ServerTickEvent declares getServer()Lnet/minecraft/server/MinecraftServer;
    // the surface has no MinecraftServer row.
    (
        "net/neoforged/neoforge/event/tick/ServerTickEvent$Pre",
        "getServer",
        "()Lnet/minecraft/server/MinecraftServer;",
        HostCallKind::EventGetServer,
    ),
    (
        "net/neoforged/neoforge/event/tick/ServerTickEvent$Post",
        "getServer",
        "()Lnet/minecraft/server/MinecraftServer;",
        HostCallKind::EventGetServer,
    ),
    // PlayerInteractEvent inherits pos/level/player accessors and implements
    // ICancellableEvent.
    (
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock",
        "getPlayer",
        "()Lnet/minecraft/world/entity/player/Player;",
        HostCallKind::EventGetPlayer,
    ),
    (
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock",
        "getPos",
        "()Lnet/minecraft/core/BlockPos;",
        HostCallKind::EventGetPos,
    ),
    (
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock",
        "getLevel",
        "()Lnet/minecraft/world/level/Level;",
        HostCallKind::EventGetLevel,
    ),
    (
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock",
        "setCanceled",
        "(Z)V",
        HostCallKind::EventSetCanceled,
    ),
    (
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock",
        "isCanceled",
        "()Z",
        HostCallKind::EventIsCanceled,
    ),
    (
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickItem",
        "getPlayer",
        "()Lnet/minecraft/world/entity/player/Player;",
        HostCallKind::EventGetPlayer,
    ),
    (
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickItem",
        "getLevel",
        "()Lnet/minecraft/world/level/Level;",
        HostCallKind::EventGetLevel,
    ),
    (
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickItem",
        "setCanceled",
        "(Z)V",
        HostCallKind::EventSetCanceled,
    ),
    (
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickItem",
        "isCanceled",
        "()Z",
        HostCallKind::EventIsCanceled,
    ),
    // BlockEvent.EntityMultiPlaceEvent inherits BreakEvent-shaped accessors
    // and stays cancellable through EntityPlaceEvent.
    (
        "net/neoforged/neoforge/event/level/BlockEvent$EntityMultiPlaceEvent",
        "getEntity",
        "()Lnet/minecraft/world/entity/Entity;",
        HostCallKind::EventGetEntity,
    ),
    (
        "net/neoforged/neoforge/event/level/BlockEvent$EntityMultiPlaceEvent",
        "getPos",
        "()Lnet/minecraft/core/BlockPos;",
        HostCallKind::EventGetPos,
    ),
    (
        "net/neoforged/neoforge/event/level/BlockEvent$EntityMultiPlaceEvent",
        "getState",
        "()Lnet/minecraft/world/level/block/state/BlockState;",
        HostCallKind::EventGetBlockState,
    ),
    (
        "net/neoforged/neoforge/event/level/BlockEvent$EntityMultiPlaceEvent",
        "getLevel",
        "()Lnet/minecraft/world/level/LevelAccessor;",
        HostCallKind::EventGetLevel,
    ),
    (
        "net/neoforged/neoforge/event/level/BlockEvent$EntityMultiPlaceEvent",
        "setCanceled",
        "(Z)V",
        HostCallKind::EventSetCanceled,
    ),
    (
        "net/neoforged/neoforge/event/level/BlockEvent$EntityMultiPlaceEvent",
        "isCanceled",
        "()Z",
        HostCallKind::EventIsCanceled,
    ),
    // LivingDeathEvent: `getEntity()` only; not cancellable in 1.21.1.
    (
        "net/neoforged/neoforge/event/entity/living/LivingDeathEvent",
        "getEntity",
        "()Lnet/minecraft/world/entity/LivingEntity;",
        HostCallKind::EventGetEntity,
    ),
    // EntityJoinLevelEvent: entity + level, and it does implement
    // ICancellableEvent.
    (
        "net/neoforged/neoforge/event/entity/EntityJoinLevelEvent",
        "getEntity",
        "()Lnet/minecraft/world/entity/Entity;",
        HostCallKind::EventGetEntity,
    ),
    (
        "net/neoforged/neoforge/event/entity/EntityJoinLevelEvent",
        "getLevel",
        "()Lnet/minecraft/world/level/Level;",
        HostCallKind::EventGetLevel,
    ),
    (
        "net/neoforged/neoforge/event/entity/EntityJoinLevelEvent",
        "setCanceled",
        "(Z)V",
        HostCallKind::EventSetCanceled,
    ),
    (
        "net/neoforged/neoforge/event/entity/EntityJoinLevelEvent",
        "isCanceled",
        "()Z",
        HostCallKind::EventIsCanceled,
    ),
    // LivingDamageEvent$Post carries the damage accessors; not cancellable.
    (
        "net/neoforged/neoforge/event/entity/living/LivingDamageEvent$Post",
        "getEntity",
        "()Lnet/minecraft/world/entity/LivingEntity;",
        HostCallKind::EventGetEntity,
    ),
    (
        "net/neoforged/neoforge/event/entity/living/LivingDamageEvent$Post",
        "getNewDamage",
        "()F",
        HostCallKind::EventGetDamage,
    ),
];

/// Locations the loader tries, in order: `MEGU_SHIM_SURFACE_DIR` when set
/// (one directory holding `neoforge-events/` and `fabric-probe/`), then
/// `<crate>/../compat`, then `./compat`.
pub(super) fn loader_surface_search_paths() -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    if let Ok(dir) = std::env::var("MEGU_SHIM_SURFACE_DIR") {
        let dir = std::path::PathBuf::from(dir);
        paths.push(dir.join("neoforge-events").join("shim-surface.json"));
        paths.push(dir.join("fabric-probe").join("shim-surface.json"));
        return paths;
    }
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(manifest) = std::env::var("CARGO_MANIFEST_DIR") {
        // `mod-adapter-core/` → repository root.
        roots.push(std::path::PathBuf::from(manifest).join(".."));
    }
    roots.push(std::path::PathBuf::from("."));
    for root in roots {
        let compat = root.join("compat");
        paths.push(compat.join("neoforge-events").join("shim-surface.json"));
        paths.push(compat.join("fabric-probe").join("shim-surface.json"));
    }
    paths
}

/// Minimal JSON reader for the surface files.
///
/// The crate has no `serde` dependency (path-local only), and the surface
/// schema is a two-level object of string arrays, so a bounded recursive
/// descent parser is the smallest exact reader. Errors are strings because a
/// malformed surface is an operator error, not a VM failure.
pub(super) mod shim_json {
    use std::collections::BTreeMap;

    /// One JSON value.
    #[derive(Clone, Debug, PartialEq)]
    pub enum Json {
        /// `null`.
        Null,
        /// `true` / `false`.
        Bool(bool),
        /// A number (only object keys and string arrays matter here).
        Number(f64),
        /// A string, with escapes already resolved.
        String(String),
        /// An array.
        Array(Vec<Json>),
        /// An object, key-sorted so parsing is deterministic.
        Object(BTreeMap<String, Json>),
    }

    impl Json {
        /// The value as an object.
        pub fn as_object(&self) -> Option<&BTreeMap<String, Json>> {
            match self {
                Self::Object(map) => Some(map),
                _ => None,
            }
        }

        /// The value as an array.
        pub fn as_array(&self) -> Option<&[Json]> {
            match self {
                Self::Array(items) => Some(items),
                _ => None,
            }
        }

        /// The value as a string.
        pub fn as_str(&self) -> Option<&str> {
            match self {
                Self::String(text) => Some(text),
                _ => None,
            }
        }
    }

    /// Parse one complete JSON document.
    pub fn parse(text: &str) -> Result<Json, String> {
        let bytes = text.as_bytes();
        let mut pos = 0usize;
        let value = parse_value(bytes, &mut pos)?;
        skip_ws(bytes, &mut pos);
        if pos != bytes.len() {
            return Err(format!("trailing bytes at {pos}"));
        }
        Ok(value)
    }

    fn skip_ws(bytes: &[u8], pos: &mut usize) {
        while *pos < bytes.len() && matches!(bytes[*pos], b' ' | b'\t' | b'\n' | b'\r') {
            *pos += 1;
        }
    }

    fn parse_value(bytes: &[u8], pos: &mut usize) -> Result<Json, String> {
        skip_ws(bytes, pos);
        let Some(byte) = bytes.get(*pos).copied() else {
            return Err("unexpected end of input".to_string());
        };
        match byte {
            b'{' => parse_object(bytes, pos),
            b'[' => parse_array(bytes, pos),
            b'"' => Ok(Json::String(parse_string(bytes, pos)?)),
            b't' => {
                expect_literal(bytes, pos, "true")?;
                Ok(Json::Bool(true))
            }
            b'f' => {
                expect_literal(bytes, pos, "false")?;
                Ok(Json::Bool(false))
            }
            b'n' => {
                expect_literal(bytes, pos, "null")?;
                Ok(Json::Null)
            }
            b'-' | b'0'..=b'9' => parse_number(bytes, pos),
            other => Err(format!("unexpected byte 0x{other:02x} at {pos}")),
        }
    }

    fn expect_literal(bytes: &[u8], pos: &mut usize, literal: &str) -> Result<(), String> {
        if bytes[*pos..].starts_with(literal.as_bytes()) {
            *pos += literal.len();
            Ok(())
        } else {
            Err(format!("expected {literal} at {pos}"))
        }
    }

    fn parse_object(bytes: &[u8], pos: &mut usize) -> Result<Json, String> {
        *pos += 1; // '{'
        let mut map = BTreeMap::new();
        skip_ws(bytes, pos);
        if bytes.get(*pos) == Some(&b'}') {
            *pos += 1;
            return Ok(Json::Object(map));
        }
        loop {
            skip_ws(bytes, pos);
            let key = parse_string(bytes, pos)?;
            skip_ws(bytes, pos);
            if bytes.get(*pos) != Some(&b':') {
                return Err(format!("expected ':' at {pos}"));
            }
            *pos += 1;
            let value = parse_value(bytes, pos)?;
            map.insert(key, value);
            skip_ws(bytes, pos);
            match bytes.get(*pos) {
                Some(b',') => {
                    *pos += 1;
                }
                Some(b'}') => {
                    *pos += 1;
                    return Ok(Json::Object(map));
                }
                _ => return Err(format!("expected ',' or '}}' at {pos}")),
            }
        }
    }

    fn parse_array(bytes: &[u8], pos: &mut usize) -> Result<Json, String> {
        *pos += 1; // '['
        let mut items = Vec::new();
        skip_ws(bytes, pos);
        if bytes.get(*pos) == Some(&b']') {
            *pos += 1;
            return Ok(Json::Array(items));
        }
        loop {
            items.push(parse_value(bytes, pos)?);
            skip_ws(bytes, pos);
            match bytes.get(*pos) {
                Some(b',') => {
                    *pos += 1;
                }
                Some(b']') => {
                    *pos += 1;
                    return Ok(Json::Array(items));
                }
                _ => return Err(format!("expected ',' or ']' at {pos}")),
            }
        }
    }

    fn parse_string(bytes: &[u8], pos: &mut usize) -> Result<String, String> {
        if bytes.get(*pos) != Some(&b'"') {
            return Err(format!("expected string at {pos}"));
        }
        *pos += 1;
        let mut out = String::new();
        loop {
            let byte = *bytes.get(*pos).ok_or("unterminated string")?;
            *pos += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let escape = *bytes.get(*pos).ok_or("unterminated escape")?;
                    *pos += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hex = bytes
                                .get(*pos..*pos + 4)
                                .ok_or("truncated \\u escape")?;
                            let text = std::str::from_utf8(hex).map_err(|e| e.to_string())?;
                            let code = u32::from_str_radix(text, 16).map_err(|e| e.to_string())?;
                            *pos += 4;
                            out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                        }
                        other => return Err(format!("unknown escape \\{}", other as char)),
                    }
                }
                other => out.push(other as char),
            }
        }
    }

    fn parse_number(bytes: &[u8], pos: &mut usize) -> Result<Json, String> {
        let start = *pos;
        while *pos < bytes.len()
            && matches!(bytes[*pos], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
        {
            *pos += 1;
        }
        let text = std::str::from_utf8(&bytes[start..*pos]).map_err(|e| e.to_string())?;
        text.parse::<f64>()
            .map(Json::Number)
            .map_err(|e| format!("bad number {text}: {e}"))
    }
}

/// Optional local generated surface overlays produced from the user's own
/// Vanilla 1.21.1 JAR + Mojang mappings (`tools/gen_shim_surface.py`).
/// Missing optional overlays are silently skipped (no-data CI has no vanilla
/// JAR); malformed existing overlays are logged.
pub(super) fn optional_overlay_search_paths() -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    if let Ok(explicit) = std::env::var("MEGU_SHIM_SURFACE_OVERLAY") {
        for part in explicit.split(':').filter(|s| !s.is_empty()) {
            paths.push(std::path::PathBuf::from(part));
        }
        return paths;
    }
    if let Ok(dir) = std::env::var("MEGU_SHIM_SURFACE_DIR") {
        let dir = std::path::PathBuf::from(dir);
        paths.push(
            dir.join("neoforge-events")
                .join(".build")
                .join("generated")
                .join("shim-surface.json"),
        );
        paths.push(
            dir.join("fabric-probe")
                .join(".build")
                .join("generated")
                .join("shim-surface.json"),
        );
        return paths;
    }
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(manifest) = std::env::var("CARGO_MANIFEST_DIR") {
        roots.push(std::path::PathBuf::from(manifest).join(".."));
    }
    roots.push(std::path::PathBuf::from("."));
    for root in roots {
        let compat = root.join("compat");
        paths.push(
            compat
                .join("neoforge-events")
                .join(".build")
                .join("generated")
                .join("shim-surface.json"),
        );
        paths.push(
            compat
                .join("fabric-probe")
                .join(".build")
                .join("generated")
                .join("shim-surface.json"),
        );
    }
    paths
}

/// Parse one surface document into `surface`.
pub(super) fn absorb_surface_json(surface: &mut ShimSurface, text: &str) -> Result<(), String> {
    let root = shim_json::parse(text)?;
    let Some(root) = root.as_object() else {
        return Err("surface root is not an object".to_string());
    };
    // `classes` is the NeoForge shape; the Fabric probe additionally splits
    // the same facts into `runtime.named` / `runtime.intermediary`.
    let mut pools: Vec<&shim_json::Json> = Vec::new();
    if let Some(classes) = root.get("classes") {
        pools.push(classes);
    }
    if let Some(runtime) = root.get("runtime") {
        if let Some(runtime) = runtime.as_object() {
            for pool in runtime.values() {
                pools.push(pool);
            }
        }
    }
    for pool in pools {
        let Some(pool) = pool.as_object() else {
            return Err("surface class map is not an object".to_string());
        };
        for (class, spec) in pool {
            let Some(spec) = spec.as_object() else {
                return Err(format!("class {class} is not an object"));
            };
            let backing = match spec.get("backing") {
                Some(val) => {
                    let Some(raw) = val.as_str() else {
                        return Err(format!("class {class} backing is not a string"));
                    };
                    ShimBacking::parse(raw)?
                }
                None => ShimBacking::BackedCore,
            };
            let super_class = match spec.get("super") {
                Some(shim_json::Json::Null) | None => None,
                Some(val) => {
                    let Some(raw) = val.as_str() else {
                        return Err(format!("class {class} super is not a string"));
                    };
                    if raw.is_empty() {
                        None
                    } else {
                        Some(raw.to_string())
                    }
                }
            };
            let mut interfaces = Vec::new();
            if let Some(items) = spec.get("interfaces") {
                let Some(items) = items.as_array() else {
                    return Err(format!("class {class} interfaces is not an array"));
                };
                for item in items {
                    let Some(text) = item.as_str() else {
                        return Err(format!("class {class} interfaces entry is not a string"));
                    };
                    interfaces.push(text.to_string());
                }
            }
            let row = surface
                .classes
                .entry(class.clone())
                .or_insert_with(|| ShimClassSurface {
                    methods: Vec::new(),
                    fields: Vec::new(),
                    at_fields: Vec::new(),
                    super_class: None,
                    interfaces: Vec::new(),
                    backing,
                });
            if backing.precedence() > row.backing.precedence() {
                row.backing = backing;
            }
            if row.super_class.is_none() && super_class.is_some() {
                row.super_class = super_class;
            }
            for iface in interfaces {
                if !row.interfaces.iter().any(|existing| existing == &iface) {
                    row.interfaces.push(iface);
                }
            }
            // Fail-closed: `SignatureOnlyUnbacked` rows enrich hierarchy only;
            // they never inject unbacked methods or fields into backed lists.
            if !backing.is_backed() {
                continue;
            }
            for key in ["methods", "fields", "at_fields"] {
                let Some(items) = spec.get(key) else {
                    continue;
                };
                let Some(items) = items.as_array() else {
                    return Err(format!("class {class} {key} is not an array"));
                };
                for item in items {
                    let Some(text) = item.as_str() else {
                        return Err(format!("class {class} {key} entry is not a string"));
                    };
                    let target = match key {
                        "methods" => &mut row.methods,
                        "fields" => &mut row.fields,
                        _ => &mut row.at_fields,
                    };
                    if !target.iter().any(|existing| existing == text) {
                        target.push(text.to_string());
                    }
                }
            }
        }
    }
    Ok(())
}

pub(super) fn load_shim_surface() -> (ShimSurface, ShimSurfaceProvenance) {
    let mut surface = ShimSurface::default();
    let mut paths = Vec::new();
    let mut errors = Vec::new();
    for path in loader_surface_search_paths() {
        let display = path.display().to_string();
        if paths.iter().any(|existing| existing == &display) {
            continue;
        }
        match std::fs::read_to_string(&path) {
            Ok(text) => match absorb_surface_json(&mut surface, &text) {
                Ok(()) => paths.push(display),
                Err(error) => errors.push(format!("{}: {error}", path.display())),
            },
            Err(error) => errors.push(format!("{}: {error}", path.display())),
        }
    }
    for overlay in optional_overlay_search_paths() {
        if !overlay.is_file() {
            continue;
        }
        let display = overlay.display().to_string();
        if paths.iter().any(|existing| existing == &display) {
            continue;
        }
        match std::fs::read_to_string(&overlay) {
            Ok(text) => match absorb_surface_json(&mut surface, &text) {
                Ok(()) => paths.push(display),
                Err(error) => errors.push(format!("{}: {error}", overlay.display())),
            },
            Err(error) => errors.push(format!("{}: {error}", overlay.display())),
        }
    }
    if paths.is_empty() {
        // Degraded but explicit: the compile-time copies are the same bytes the
        // checked-in files carry, and this is logged, never silent.
        for (name, text) in [
            (
                "compat/neoforge-events/shim-surface.json",
                EMBEDDED_NEOFORGE_SHIM_SURFACE,
            ),
            (
                "compat/fabric-probe/shim-surface.json",
                EMBEDDED_FABRIC_SHIM_SURFACE,
            ),
        ] {
            if let Err(error) = absorb_surface_json(&mut surface, text) {
                errors.push(format!("embedded {name}: {error}"));
            }
        }
        eprintln!(
            "[megu-vm] shim surface files unreadable; using embedded copies: {}",
            errors.join("; ")
        );
        return (surface, ShimSurfaceProvenance::EmbeddedFallback { errors });
    }
    for error in &errors {
        eprintln!("[megu-vm] shim surface ignored {error}");
    }
    (
        surface,
        ShimSurfaceProvenance::Files {
            paths: paths.iter().map(|path| path.to_string()).collect(),
        },
    )
}

pub(super) fn shim_surface_cell() -> &'static (ShimSurface, ShimSurfaceProvenance) {
    static CELL: OnceLock<(ShimSurface, ShimSurfaceProvenance)> = OnceLock::new();
    CELL.get_or_init(load_shim_surface)
}

/// The merged loader shim surfaces, loaded from
/// `compat/{neoforge-events,fabric-probe}/shim-surface.json` on first use.
pub fn shim_surface() -> &'static ShimSurface {
    &shim_surface_cell().0
}

/// Where [`shim_surface`] came from (files, or the logged embedded fallback).
pub fn shim_surface_provenance() -> &'static ShimSurfaceProvenance {
    &shim_surface_cell().1
}

/// `true` when the loaded surface proves `class` implements NeoForge's
/// `ICancellableEvent`. Rows from [`SURFACE_GAP_EVENT_ROWS`] are honoured too,
/// because they carry the same javap evidence for classes the probe does not
/// extract yet.
pub fn event_is_cancellable(class: &str) -> bool {
    if shim_surface().is_cancellable_event(class) {
        return true;
    }
    SURFACE_GAP_EVENT_ROWS.iter().any(|(gap_class, name, _, _)| {
        *gap_class == class && *name == "setCanceled"
    })
}
