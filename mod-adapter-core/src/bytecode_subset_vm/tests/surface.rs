// SPDX-License-Identifier: LGPL-3.0-or-later
//! Shim surface loading, cancellability, and the declared surface gap rows.

use super::*;

#[test]
fn shim_surface_loader_populates_cancellability_and_arena_facts() {
    let surface = shim_surface();
    assert!(
        surface.len() > 50,
        "the loaded surface must carry the probe classes, got {}",
        surface.len()
    );
    // Cancellable: exactly the classes javap shows setCanceled + isCanceled
    // on, plus the declared gap rows.
    for class in [
        "net/neoforged/neoforge/event/level/BlockEvent$BreakEvent",
        "net/neoforged/neoforge/event/level/BlockEvent$EntityPlaceEvent",
        "net/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent",
        "net/neoforged/neoforge/event/ServerChatEvent",
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock",
        "net/neoforged/neoforge/event/entity/EntityJoinLevelEvent",
        "net/neoforged/neoforge/event/entity/living/LivingDeathEvent",
    ] {
        assert!(event_is_cancellable(class), "{class} must be cancellable");
    }
    // Not cancellable in NeoForge 1.21.1 (audit P0-10).
    for class in [
        "net/neoforged/neoforge/event/tick/ServerTickEvent$Pre",
        "net/neoforged/neoforge/event/tick/ServerTickEvent$Post",
        "net/neoforged/neoforge/event/RegisterCommandsEvent",
        "net/neoforged/neoforge/event/entity/living/LivingDamageEvent",
        "net/neoforged/neoforge/event/entity/living/LivingDamageEvent$Pre",
        "net/neoforged/neoforge/event/entity/living/LivingDamageEvent$Post",
    ] {
        assert!(
            !event_is_cancellable(class),
            "{class} must not be cancellable"
        );
        assert!(matches!(
            resolve_host_call(class, "setCanceled", "(Z)V"),
            HostResolution::Unknown
        ));
        assert!(matches!(
            resolve_host_call(class, "isCanceled", "()Z"),
            HostResolution::Unknown
        ));
    }
    // Arena constructors come from the same data; `java/lang/Object()` is a pure sentinel token.
    assert!(arena_constructible("net/minecraft/core/BlockPos", Some("(III)V")));
    assert!(!arena_constructible("net/minecraft/core/BlockPos", Some("(DD)V")));
    assert!(arena_constructible("java/lang/Object", Some("()V")));
    assert!(!arena_constructible("com/example/UnbackedForeign", Some("()V")));
    // Provenance is always known: files, or the logged embedded fallback.
    match shim_surface_provenance() {
        ShimSurfaceProvenance::Files { paths } => {
            assert!(!paths.is_empty());
            assert!(paths.iter().any(|path| path.contains("shim-surface.json")));
        }
        ShimSurfaceProvenance::EmbeddedFallback { errors } => {
            assert!(!errors.is_empty());
        }
    }
}

/// Every accessor the surface grants must resolve through the VM's host
/// allowlist — that is what makes the data path load-bearing rather than
/// decorative (and proves the VM is not keeping a second copy).
#[test]
fn every_surface_event_grant_resolves_to_a_host_kind() {
    let grants = shim_surface().event_accessor_grants();
    assert!(!grants.is_empty(), "the surface must grant event accessors");
    for (class, name, descriptor, kind) in grants {
        match resolve_host_call(&class, &name, &descriptor) {
            HostResolution::Kind(resolved) => assert_eq!(
                resolved, kind,
                "{class}.{name}{descriptor} resolved to a different kind"
            ),
            other => panic!("{class}.{name}{descriptor} did not resolve: {other:?}"),
        }
    }
    // And the surface scopes accessors per class: `getPos` exists on
    // `BreakEvent`, never on a tick event.
    assert!(matches!(
        resolve_host_call(
            "net/neoforged/neoforge/event/level/BlockEvent$BreakEvent",
            "getPos",
            "()Lnet/minecraft/core/BlockPos;"
        ),
        HostResolution::Kind(HostCallKind::EventGetPos)
    ));
    assert!(matches!(
        resolve_host_call(
            "net/neoforged/neoforge/event/tick/ServerTickEvent$Pre",
            "getPos",
            "()Lnet/minecraft/core/BlockPos;"
        ),
        HostResolution::Unknown
    ));
    // A non-event class that happens to declare `getLevel()` is not an
    // event accessor.
    assert!(matches!(
        resolve_host_call(
            "net/minecraft/world/level/block/entity/BlockEntity",
            "getLevel",
            "()Lnet/minecraft/world/level/Level;"
        ),
        HostResolution::Unknown
    ));
}

#[test]
fn shim_surface_json_parser_reads_the_checked_in_files() {
    let mut parsed = ShimSurface::default();
    for path in [
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../compat/neoforge-events/shim-surface.json"
        ),
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../compat/fabric-probe/shim-surface.json"
        ),
    ] {
        let text = std::fs::read_to_string(path).expect("surface file");
        absorb_surface_json(&mut parsed, &text).expect("surface parses");
    }
    // Every checked-in class must be present in the active surface (which
    // may also carry locally generated backed classes from `.build/generated`).
    let embedded = shim_surface();
    assert!(embedded.len() >= parsed.len());
    for class in parsed.class_names() {
        assert!(embedded.class(class).is_some(), "{class} missing from active surface");
    }
    // A malformed document is an error, never a silent empty surface.
    assert!(absorb_surface_json(&mut ShimSurface::default(), "{").is_err());
    assert!(absorb_surface_shape_error());
}

/// The declared gap rows are counted, unique, and not a second mapping.
///
/// The rows exist because the NeoForge probe's class set
/// (`compat/neoforge-events/java/**` + `dependencies.json`) does not cover
/// these events yet, so the count is pinned: extending the probe is the
/// fix and an added row is a review event. Every row is a *class* fact —
/// the accessor kind must be the one [`event_accessor_kind`] already
/// assigns to that `(name, descriptor)`, and a row can only make its class
/// cancellable by carrying `setCanceled` itself.
#[test]
fn shim_surface_gap_rows_are_declared() {
    assert_eq!(
        SURFACE_GAP_EVENT_ROWS.len(),
        24,
        "the declared gap rows are counted debt; extend the probe instead of the table"
    );
    let mut seen = std::collections::BTreeSet::new();
    for (class, name, descriptor, kind) in SURFACE_GAP_EVENT_ROWS {
        assert!(
            is_loader_event_class(class),
            "{class} is not a loader event class"
        );
        assert!(
            seen.insert((*class, *name, *descriptor)),
            "{class}.{name}{descriptor} is declared twice"
        );
        assert_eq!(
            event_accessor_kind(name, descriptor),
            Some(*kind),
            "{class}.{name}{descriptor} disagrees with the shared accessor mapping"
        );
        if shim_surface().class(class).is_none() {
            let declares_cancel =
                SURFACE_GAP_EVENT_ROWS.iter().any(|(row_class, row_name, _, _)| {
                    *row_class == *class && *row_name == "setCanceled"
                });
            assert_eq!(event_is_cancellable(class), declares_cancel, "{class}");
        }
    }
}

#[test]
fn non_cancellable_events_reject_set_canceled_at_verify_time() {
    // `event.setCanceled(true)` on a tick event must be a verification
    // failure naming the call, not a silently dropped call at run time.
    for class in [
        "net/neoforged/neoforge/event/tick/ServerTickEvent$Pre",
        "net/neoforged/neoforge/event/RegisterCommandsEvent",
        "net/neoforged/neoforge/event/entity/living/LivingDamageEvent$Pre",
    ] {
        let mut a = ClassAssembler::new("com/example/BadCancel");
        let cancel = a.cp.method_ref(class, "setCanceled", "(Z)V");
        let descriptor = format!("(L{class};)V");
        let bytes = a.finish(&[MethodSpec::static_method(
            "hook",
            &descriptor,
            3,
            2,
            code(&[&bc(ALOAD_0), &bc(ICONST_1), &invoke(INVOKEVIRTUAL, cancel), &bc(RETURN)]),
        )]);
        let class_file = parse(&bytes);
        let error = verify_wide_method(&class_file, "hook", &descriptor)
            .expect_err("setCanceled on a non-cancellable event must fail");
        assert!(
            matches!(error, VmError::UnknownHostCall { .. }),
            "{class}: got {error:?}"
        );
    }
    // The cancellable row still verifies and runs.
    let class = "net/neoforged/neoforge/event/level/BlockEvent$FarmlandTrampleEvent";
    let mut a = ClassAssembler::new("com/example/GoodCancel");
    let cancel = a.cp.method_ref(class, "setCanceled", "(Z)V");
    let descriptor = format!("(L{class};)V");
    let bytes = a.finish(&[MethodSpec::static_method(
        "hook",
        &descriptor,
        3,
        2,
        code(&[&bc(ALOAD_0), &bc(ICONST_1), &invoke(INVOKEVIRTUAL, cancel), &bc(RETURN)]),
    )]);
    let class_file = parse(&bytes);
    verify_wide_method(&class_file, "hook", &descriptor).expect("trample is cancellable");
}

#[test]
fn scan_method_opcodes_reports_the_same_set_the_table_publishes() {
    let a = ClassAssembler::new("com/example/Scan");
    let bytes = a.finish(&[MethodSpec::static_method(
        "shift",
        "(I)I",
        2,
        1,
        code(&[&bc(ILOAD_0), &bc(BIPUSH), &[3], &bc(0x7C), &bc(IRETURN)]),
    )]);
    let class = parse(&bytes);
    let opcodes = scan_method_opcodes(&class, "shift", "(I)I").expect("scan");
    let decoded: Vec<u8> = opcodes.iter().map(|(_, opcode)| *opcode).collect();
    assert_eq!(decoded, vec![ILOAD_0, BIPUSH, 0x7C, IRETURN]);
    assert_eq!(opcodes[0].0, 0);
    for (_, opcode) in &opcodes {
        assert!(tier2_supported_opcode(*opcode));
    }
    // An opcode outside the table is reported with its offset.
    let a = ClassAssembler::new("com/example/ScanBad");
    let bytes = a.finish(&[MethodSpec::static_method(
        "bad",
        "()V",
        1,
        0,
        code(&[&bc(0xA8), &bc(0x00), &bc(0x03), &bc(RETURN)]), // deprecated jsr
    )]);
    let class = parse(&bytes);
    let error = scan_method_opcodes(&class, "bad", "()V").expect_err("jsr is outside");
    assert!(matches!(error, VmError::DisallowedOpcode { opcode: 0xA8, .. }));
}
