// SPDX-License-Identifier: LGPL-3.0-or-later
//! The static Minecraft/JDK host-call allowlist (`HOST_ALLOWLIST`) and the resolver that maps
//! a symbolic call site onto an allowlisted `HostCallKind`.

use super::*;

/// One allowlist row: any `class` in `classes` × any `name` in `names`
/// × any `descriptor` in `descriptors` resolves to `kind`. Descriptors
/// are enforced so e.g. `Math.max(II)I` (int overload) cannot smuggle a
/// float host call past the signature contract.
pub(super) struct HostAllow {
    pub(super) kind: HostCallKind,
    pub(super) classes: &'static [&'static str],
    pub(super) names: &'static [&'static str],
    pub(super) descriptors: &'static [&'static str],
}

/// Mojang-mapped player classes plus the clean symbolic surface.
pub(super) const PLAYER_CLASSES: &[&str] = &[
    "net/minecraft/world/entity/player/Player",
    "net/minecraft/world/entity/player/ServerPlayer",
    "net/minecraft/world/entity/LivingEntity",
    "net/minecraft/world/entity/Entity",
    "megu/api/Player",
    "megu/Player",
];

pub(super) const LEVEL_CLASSES: &[&str] = &[
    "net/minecraft/world/level/Level",
    "net/minecraft/world/level/LevelAccessor",
    "net/minecraft/server/level/ServerLevel",
    "megu/api/Level",
    "megu/Level",
];

/// Forge/NeoForge damage events plus the clean symbolic event surface.
pub(super) const EVENT_CLASSES: &[&str] = &[
    "net/minecraftforge/event/entity/living/LivingDamageEvent",
    "net/minecraftforge/event/entity/living/LivingHurtEvent",
    "net/neoforged/neoforge/event/entity/living/LivingDamageEvent",
    "megu/api/Event",
    "megu/api/DamageEvent",
    "megu/Event",
];

// ---------------------------------------------------------------------------
// Real NeoForge 1.21.1 `net.neoforged.neoforge.event.*` event accessors are
// *not* listed here: the class/method/cancellability facts come from
// `compat/neoforge-events/shim-surface.json` through [`shim_surface`], and the
// rows the probe does not extract yet live in [`SURFACE_GAP_EVENT_ROWS`].
// ---------------------------------------------------------------------------

pub(super) const MATH_CLASSES: &[&str] = &[
    "java/lang/Math",
    "net/minecraft/util/Mth",
    "megu/api/Math",
];

pub(super) const CLAMP_CLASSES: &[&str] = &["net/minecraft/util/Mth", "megu/api/Math"];

pub(super) const HOST_ALLOWLIST: &[HostAllow] = &[
    HostAllow {
        kind: HostCallKind::PlayerGetHealth,
        classes: PLAYER_CLASSES,
        names: &["getHealth"],
        descriptors: &["()F"],
    },
    HostAllow {
        kind: HostCallKind::PlayerSetHealth,
        classes: PLAYER_CLASSES,
        names: &["setHealth"],
        descriptors: &["(F)V"],
    },
    HostAllow {
        kind: HostCallKind::PlayerSendMessage,
        classes: PLAYER_CLASSES,
        names: &[
            "sendMessage",
            "sendSystemMessage",
            "displayClientMessage",
            "sendLiteralMessage",
        ],
        descriptors: &[
            "(Ljava/lang/String;)V",
            "(Lnet/minecraft/network/chat/Component;)V",
        ],
    },
    HostAllow {
        kind: HostCallKind::PlayerGiveItem,
        classes: PLAYER_CLASSES,
        names: &["giveItem", "give", "addItem"],
        descriptors: &["(Ljava/lang/String;I)V"],
    },
    HostAllow {
        kind: HostCallKind::LevelGetBlock,
        classes: LEVEL_CLASSES,
        names: &["getBlock", "getBlockId", "getBlockName"],
        descriptors: &[
            "(III)Ljava/lang/String;",
            "(III)Lnet/minecraft/world/level/block/state/BlockState;",
        ],
    },
    HostAllow {
        kind: HostCallKind::LevelSetBlock,
        classes: LEVEL_CLASSES,
        names: &["setBlock", "setBlockId"],
        descriptors: &["(IIILjava/lang/String;)V"],
    },
    HostAllow {
        kind: HostCallKind::EventGetDamage,
        classes: EVENT_CLASSES,
        names: &["getDamage", "getAmount", "getOriginalDamage"],
        descriptors: &["()F"],
    },
    HostAllow {
        kind: HostCallKind::EventSetDamage,
        classes: EVENT_CLASSES,
        names: &["setDamage", "setAmount"],
        descriptors: &["(F)V"],
    },
    HostAllow {
        kind: HostCallKind::EventCancel,
        classes: EVENT_CLASSES,
        names: &["cancel", "setCancelled"],
        descriptors: &["()V"],
    },
    // NeoForge 1.21.1 event accessors are resolved by
    // `resolve_surface_event_accessor` from the loaded shim surface, so the
    // per-accessor class scoping is data instead of rows here.
    HostAllow {
        kind: HostCallKind::MathMaxFloat,
        classes: MATH_CLASSES,
        names: &["max"],
        descriptors: &["(FF)F"],
    },
    HostAllow {
        kind: HostCallKind::MathMinFloat,
        classes: MATH_CLASSES,
        names: &["min"],
        descriptors: &["(FF)F"],
    },
    HostAllow {
        kind: HostCallKind::MathClampFloat,
        classes: CLAMP_CLASSES,
        names: &["clamp", "clampFloat"],
        descriptors: &["(FFF)F"],
    },
];

/// Classify one `(class, name, descriptor)` invocation target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HostResolution {
    /// Fully allowlisted.
    Kind(HostCallKind),
    /// Class + name matched but no descriptor did.
    SignatureMismatch,
    /// Class is on the explicit forbidden list.
    Forbidden,
    /// Nothing matched — rejected all the same.
    Unknown,
}

pub(super) fn resolve_host_call(class: &str, name: &str, descriptor: &str) -> HostResolution {
    if is_forbidden_class(class) {
        return HostResolution::Forbidden;
    }
    let mut name_matched = false;
    for entry in HOST_ALLOWLIST {
        if !entry.classes.contains(&class) || !entry.names.contains(&name) {
            continue;
        }
        name_matched = true;
        if entry.descriptors.contains(&descriptor) {
            return HostResolution::Kind(entry.kind);
        }
    }
    // Event accessors come from the extracted shim surfaces: a call resolves
    // only for the classes that actually declare the method there (so
    // `getPos` on a tick event stays `UnknownHostCall`), and
    // `setCanceled`/`isCanceled` only for the classes the surface proves
    // implement `ICancellableEvent`.
    match resolve_surface_event_accessor(class, name, descriptor) {
        SurfaceResolution::Kind(kind) => return HostResolution::Kind(kind),
        SurfaceResolution::SignatureMismatch => name_matched = true,
        SurfaceResolution::Unknown => {}
    }
    if name_matched {
        HostResolution::SignatureMismatch
    } else {
        HostResolution::Unknown
    }
}

/// The host bridge — the only side channel out of the VM. `args` holds
/// the receiver (instance calls) at index `0` followed by the declared
/// parameters in push order; the VM has already type-checked them
/// against [`HostCallKind::signature`]. Returning `Ok(Some(v))` for a
/// call whose signature declares a result, `Ok(None)` otherwise; a
/// result of the wrong type is re-checked by the VM and becomes
/// [`VmError::HostError`].
pub trait SubsetVmHost {
    fn call(&mut self, kind: HostCallKind, args: &[VmValue]) -> Result<Option<VmValue>, VmError>;

    /// Read one mod-owned field (a field declared by the class under
    /// verification). Defaults to a hard error, so a host that keeps no
    /// mod state still compiles and still fails closed — implement it, or
    /// wrap the host in [`ModFieldHost`] which supplies an in-memory
    /// [`FieldStore`].
    fn get_mod_field(&mut self, field: &ModFieldRef) -> Result<VmValue, VmError> {
        Err(VmError::HostError(format!(
            "host keeps no mod-owned field state (read {} {})",
            field.display_name(),
            field.descriptor
        )))
    }

    /// Write one mod-owned field. See [`Self::get_mod_field`].
    fn set_mod_field(&mut self, field: &ModFieldRef, _value: VmValue) -> Result<(), VmError> {
        Err(VmError::HostError(format!(
            "host keeps no mod-owned field state (write {} {})",
            field.display_name(),
            field.descriptor
        )))
    }
}

// ---------------------------------------------------------------------------
