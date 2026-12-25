// SPDX-License-Identifier: LGPL-3.0-or-later
//! Pre-verified transitive class/method closures: the pool every widened execution runs inside,
//! including the frozen static snapshot and the Tier-3 fail-closed owners.

use super::*;

/// Pre-verified transitive method closure and class hierarchy shared across
/// every method invoked within a [`VerifiedClassPool`] execution.
#[derive(Clone, Debug)]
pub(super) struct VerifiedPoolClosure {
    pub(super) methods: BTreeMap<(String, String, String), VerifiedMethod>,
    pub(super) hierarchy: BTreeMap<String, (Option<String>, Vec<String>)>,
    pub(super) service_providers: BTreeMap<String, Vec<String>>,
    /// Immutable closed-JAR resources registered at load time (`Class.getResourceAsStream`).
    pub(super) resources: BTreeMap<String, Vec<u8>>,
    /// Immutable class-level `RuntimeVisibleAnnotations` across pool classes:
    /// `class_internal_name -> (annotation_internal_name -> (element_name -> AnnotationValue))`.
    pub(super) class_annotations: BTreeMap<String, BTreeMap<String, BTreeMap<String, AnnotationValue>>>,
    /// Immutable `@interface` `AnnotationDefault` values:
    /// `(annotation_internal_name, element_name) -> AnnotationValue`.
    pub(super) annotation_defaults: BTreeMap<(String, String), AnnotationValue>,
    /// Concrete overrides that failed Tier-2 verification under hybrid dispatch;
    /// hitting any entry during dynamic lookup MUST fail closed with
    /// [`VmError::Tier3DispatchFallback`] rather than falling through to a superclass.
    pub(super) unverified_overrides: BTreeSet<(String, String, String)>,
    /// Boot-frozen read-only static field snapshot populated by host/Minimal-JVM
    /// bootstrap (Wave 7): allows pure Tier-2 runtime methods to read pre-initialized
    /// static fields of Tier-3 `<clinit>` classes without re-executing `<clinit>`.
    pub(super) frozen_statics: BTreeMap<(String, String), WideValue>,
    /// Pool classes whose `<clinit>()V` failed Tier-2 verification; reading a static
    /// field of any listed owner that is absent from `frozen_statics` MUST fail closed
    /// with [`VmError::Tier3DispatchFallback`] rather than fabricating a zero/null default.
    pub(super) tier3_clinit_owners: BTreeSet<String>,
}

impl VerifiedPoolClosure {
    pub(super) fn is_assignable(
        &self,
        actual: &str,
        target: &str,
        extra: Option<(&str, Option<&str>)>,
    ) -> bool {
        if actual == target || target == "java/lang/Object" {
            return true;
        }
        let mut visited: BTreeSet<&str> = BTreeSet::new();
        let mut queue: std::collections::VecDeque<&str> = std::collections::VecDeque::new();
        queue.push_back(actual);
        while let Some(cur) = queue.pop_front() {
            if !visited.insert(cur) {
                continue;
            }
            if cur == target
                || shim_surface().is_assignable_with_extra(cur, target, extra)
            {
                return true;
            }
            if let Some((sup, ifaces)) = self.hierarchy.get(cur) {
                if let Some(s) = sup.as_deref() {
                    if !s.is_empty() {
                        queue.push_back(s);
                    }
                }
                for iface in ifaces {
                    queue.push_back(iface.as_str());
                }
            }
        }
        false
    }

    pub(super) fn resolve_virtual_checked(
        &self,
        runtime_class: &str,
        fallback_owner: &str,
        name: &str,
        descriptor: &str,
    ) -> Result<Option<&VerifiedMethod>, VmError> {
        let mut cur = Some(runtime_class);
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        while let Some(cls) = cur {
            if !seen.insert(cls) {
                break;
            }
            let key = (cls.to_string(), name.to_string(), descriptor.to_string());
            if self.unverified_overrides.contains(&key) {
                return Err(VmError::Tier3DispatchFallback {
                    class: key.0,
                    method: key.1,
                    descriptor: key.2,
                });
            }
            if let Some(m) = self.methods.get(&key) {
                return Ok(Some(m));
            }
            cur = self
                .hierarchy
                .get(cls)
                .and_then(|(sup, _)| sup.as_deref())
                .filter(|s| !s.is_empty());
        }
        Ok(self.resolve_virtual(runtime_class, fallback_owner, name, descriptor))
    }

    pub(super) fn resolve_virtual(
        &self,
        runtime_class: &str,
        fallback_owner: &str,
        name: &str,
        descriptor: &str,
    ) -> Option<&VerifiedMethod> {
        let mut cur = Some(runtime_class);
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        while let Some(cls) = cur {
            if !seen.insert(cls) {
                break;
            }
            if let Some(m) = self.methods.get(&(
                cls.to_string(),
                name.to_string(),
                descriptor.to_string(),
            )) {
                return Some(m);
            }
            cur = self
                .hierarchy
                .get(cls)
                .and_then(|(sup, _)| sup.as_deref())
                .filter(|s| !s.is_empty());
        }
        // Check interface default methods along the runtime class hierarchy.
        let mut queue: std::collections::VecDeque<&str> = std::collections::VecDeque::new();
        let mut visited: BTreeSet<&str> = BTreeSet::new();
        queue.push_back(runtime_class);
        while let Some(cls) = queue.pop_front() {
            if !visited.insert(cls) {
                continue;
            }
            if let Some((sup, ifaces)) = self.hierarchy.get(cls) {
                if let Some(s) = sup.as_deref().filter(|s| !s.is_empty()) {
                    queue.push_back(s);
                }
                for iface in ifaces {
                    if let Some(m) = self.methods.get(&(
                        iface.clone(),
                        name.to_string(),
                        descriptor.to_string(),
                    )) {
                        return Some(m);
                    }
                    queue.push_back(iface.as_str());
                }
            }
        }
        self.methods.get(&(
            fallback_owner.to_string(),
            name.to_string(),
            descriptor.to_string(),
        ))
    }
}

/// Bounded multi-class closure pool holding parsed `.class` definitions from
/// one mod JAR (plus nested Jar-in-Jar / verified runtime closure classes).
///
/// [`VerifiedClassPool::verify_method_closure`] proves that the entry method
/// AND every transitively reachable pool helper, constructor, lambda target,
/// and concrete virtual/interface override satisfies the widened Tier-2 VM
/// verifier before a single instruction runs. Any poisoned callee (reflection,
/// IO/network/process, unbacked host call, disallowed opcode) rejects the
/// entire entry hook fail-closed.
#[derive(Clone, Debug, Default)]
pub struct VerifiedClassPool {
    pub(super) classes: BTreeMap<String, ParsedClassMethods>,
    pub(super) service_providers: BTreeMap<String, Vec<String>>,
    /// Explicit read-only AccessTransformer / AccessWidener `(class, field_name)` pairs.
    pub(super) at_widened_fields: BTreeSet<(String, String)>,
    /// Closed-JAR read-only resources served by `Class.getResourceAsStream` /
    /// `ClassLoader.getResourceAsStream` (never touches the host filesystem).
    pub(super) resources: BTreeMap<String, Vec<u8>>,
    /// Boot-frozen read-only static fields `(owner_internal_name, field_name) -> WideValue`.
    pub(super) frozen_statics: BTreeMap<(String, String), WideValue>,
    /// Explicitly declared absent optional-mod classes not present on the active server classpath.
    pub(super) absent_optional_dep_classes: BTreeSet<String>,
    /// When `true`, any non-core, non-forbidden third-party class absent from the pool
    /// and loaded shim surface is treated as an absent optional dependency (JVMS §5.3.5).
    pub(super) closed_world_optional_deps: bool,
}

impl VerifiedClassPool {
    /// Create an empty class pool.
    pub fn new() -> Self {
        Self {
            classes: BTreeMap::new(),
            service_providers: BTreeMap::new(),
            at_widened_fields: BTreeSet::new(),
            resources: BTreeMap::new(),
            frozen_statics: BTreeMap::new(),
            absent_optional_dep_classes: BTreeSet::new(),
            closed_world_optional_deps: false,
        }
    }

    /// Explicitly mark a non-core, non-forbidden third-party class as absent from the
    /// active dedicated-server classpath so references lower to fail-closed
    /// [`Insn::AbsentOptionalDepTrap`].
    pub fn mark_absent_optional_dep_class(&mut self, internal_name: impl Into<String>) {
        let name = internal_name.into().replace('.', "/");
        if !is_forbidden_class(&name) && !is_runtime_or_loader_core_namespace(&name) {
            self.absent_optional_dep_classes.insert(name);
        }
    }

    /// Enable or disable closed-world optional-dependency detection (Pillar 2):
    /// when enabled, any non-core, non-forbidden third-party class missing from
    /// both this pool and the loaded shim surface is classified as an absent
    /// optional dependency under JVMS §5.3.5.
    pub fn set_closed_world_optional_deps(&mut self, enabled: bool) {
        self.closed_world_optional_deps = enabled;
    }

    /// Returns `true` iff `internal` is provably absent from the active
    /// dedicated-server classpath as either a cross-loader Fabric intermediary
    /// class (`net/minecraft/class_<digits>`) or an absent optional third-party
    /// mod class. Never returns `true` for forbidden/security-sensitive or core
    /// JDK/Vanilla/NeoForge/library classes.
    pub fn is_absent_optional_dep_class(&self, internal: &str) -> bool {
        if is_forbidden_class(internal) {
            return false;
        }
        if is_fabric_intermediary_class(internal) {
            return !self.classes.contains_key(internal);
        }
        if self.absent_optional_dep_classes.contains(internal) {
            return !self.classes.contains_key(internal);
        }
        if !self.closed_world_optional_deps {
            return false;
        }
        if is_runtime_or_loader_core_namespace(internal)
            || is_client_or_datagen_trap_class(internal)
            || self.classes.contains_key(internal)
            || shim_surface().contains_class(internal)
            || builtin_arena_constructible(internal, None)
        {
            return false;
        }
        internal.contains('/') && !internal.starts_with('[')
    }

    /// Returns `true` when `internal` is provably `Dist.CLIENT`-only or
    /// datagen-only from authoritative metadata: built-in client/datagen
    /// boundaries, `@OnlyIn(Dist.CLIENT)` / `@Environment(EnvType.CLIENT)`
    /// class annotations, or inheriting from a client/datagen class in the pool.
    pub fn is_client_only_class(&self, internal: &str) -> bool {
        if is_client_or_datagen_trap_class(internal) {
            return true;
        }
        let mut cursor = Some(internal);
        let mut depth = 0usize;
        while let Some(name) = cursor {
            if depth > 64 {
                break;
            }
            depth += 1;
            let Some(cls) = self.classes.get(name) else {
                break;
            };
            if method_has_client_only_annotation(&cls.class_annotations) {
                return true;
            }
            for iface in &cls.interfaces {
                if is_client_or_datagen_trap_class(iface) {
                    return true;
                }
            }
            if !cls.super_class.is_empty() && is_client_or_datagen_trap_class(&cls.super_class) {
                return true;
            }
            cursor = (!cls.super_class.is_empty()).then_some(cls.super_class.as_str());
        }
        false
    }

    /// Seed one boot-frozen read-only static field value `(owner, field)` captured
    /// after mod `<clinit>` bootstrap (Tier-2 or Minimal-JVM bootstrapper).
    pub fn seed_frozen_static(
        &mut self,
        owner: impl Into<String>,
        field: impl Into<String>,
        value: WideValue,
    ) {
        self.frozen_statics.insert((owner.into(), field.into()), value);
    }

    /// Register one immutable read-only resource entry from a closed mod JAR.
    /// Rejects path traversal (`..`), NUL bytes, and payloads exceeding 1 MiB.
    pub fn register_resource(
        &mut self,
        path: impl Into<String>,
        bytes: Vec<u8>,
    ) -> Result<(), VmError> {
        const MAX_POOL_RESOURCES: usize = 256;
        const MAX_RESOURCE_BYTES: usize = 1024 * 1024;
        let raw = path.into().replace('\\', "/");
        let norm = raw.trim_start_matches('/').to_string();
        if norm.is_empty()
            || norm.contains('\0')
            || norm.split('/').any(|seg| seg == "..")
            || bytes.len() > MAX_RESOURCE_BYTES
            || self.resources.len() >= MAX_POOL_RESOURCES
        {
            return Err(VmError::LimitExceeded(
                "pool resource path or size cap exceeded",
            ));
        }
        self.resources.insert(norm, bytes);
        Ok(())
    }

    /// Register one read-only AccessTransformer / AccessWidener widened field
    /// `(class_internal_name, field_name)` for a backed shim-surface class.
    /// Foreign field writes (`putfield`/`putstatic`) remain strictly forbidden.
    pub fn register_at_field(
        &mut self,
        class: impl Into<String>,
        field_name: impl Into<String>,
    ) {
        let cls = class.into().replace('.', "/");
        if is_forbidden_class(&cls) {
            return;
        }
        if self.at_widened_fields.len() < 4096 {
            self.at_widened_fields.insert((cls, field_name.into()));
        }
    }

    /// Parse a NeoForge `META-INF/accesstransformer.cfg` file and register
    /// every valid field-widening entry for read-only surface verification.
    pub fn register_accesstransformer_cfg(&mut self, text: &str) {
        for raw_line in text.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3 {
                let cls = parts[1].replace('.', "/");
                let member = parts[2];
                // Field entries do not carry `(...)` method descriptors.
                if !member.contains('(') && member != "*" {
                    self.register_at_field(cls, member);
                }
            }
        }
    }

    /// Parse a Fabric `*.accesswidener` file and register every `accessible`/`mutable`
    /// field entry for read-only surface verification.
    pub fn register_accesswidener(&mut self, text: &str) {
        for raw_line in text.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() || line.starts_with("accessWidener") {
                continue;
            }
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 4 && parts[1] == "field" {
                self.register_at_field(parts[2], parts[3]);
            }
        }
    }

    /// `true` when `(class, field_name)` was widened by an explicit mod AT/AW file.
    pub fn is_at_widened_field(&self, class: &str, field_name: &str) -> bool {
        self.at_widened_fields
            .contains(&(class.to_string(), field_name.to_string()))
    }

    /// Register one static JAR `META-INF/services/<service_class>` provider
    /// class for bounded [`java/util/ServiceLoader`] lookup. Both names are
    /// internal JVM class names (`com/example/MyService`).
    pub fn register_service_provider(
        &mut self,
        service_class: impl Into<String>,
        impl_class: impl Into<String>,
    ) -> Result<(), VmError> {
        let svc = service_class.into();
        let imp = impl_class.into();
        if is_forbidden_class(&svc) {
            return Err(VmError::ForbiddenHostClass {
                offset: 0,
                class: svc,
            });
        }
        if is_forbidden_class(&imp) {
            return Err(VmError::ForbiddenHostClass {
                offset: 0,
                class: imp,
            });
        }
        let slot = self.service_providers.entry(svc).or_default();
        if !slot.contains(&imp) {
            if slot.len() >= 64 {
                return Err(VmError::LimitExceeded(
                    "VerifiedClassPool service provider cap",
                ));
            }
            slot.push(imp);
        }
        Ok(())
    }

    /// Number of parsed classes in the pool.
    pub fn len(&self) -> usize {
        self.classes.len()
    }

    /// `true` when the pool contains no classes.
    pub fn is_empty(&self) -> bool {
        self.classes.is_empty()
    }

    /// Look up one parsed class by internal name (`com/example/Helper`).
    pub fn get(&self, class_name: &str) -> Option<&ParsedClassMethods> {
        self.classes.get(class_name)
    }

    /// Insert one parsed class into the pool, rejecting forbidden JDK/host
    /// namespaces and enforcing [`MAX_POOL_CLASSES`].
    pub fn insert(&mut self, class: ParsedClassMethods) -> Result<(), VmError> {
        if is_forbidden_class(&class.class_name) {
            return Err(VmError::ForbiddenHostClass {
                offset: 0,
                class: class.class_name,
            });
        }
        if !self.classes.contains_key(&class.class_name) && self.classes.len() >= MAX_POOL_CLASSES {
            return Err(VmError::LimitExceeded("VerifiedClassPool class limit"));
        }
        self.classes.insert(class.class_name.clone(), class);
        Ok(())
    }

    /// Parse raw `.class` bytes and insert them into the pool.
    pub fn insert_bytes(&mut self, bytes: &[u8]) -> Result<(), VmError> {
        let parsed = parse_class_methods(bytes)?;
        self.insert(parsed)
    }

    /// Best-effort JAR scan insertion: ignores malformed/non-class/forbidden
    /// entries and returns `true` if a class was added.
    pub fn insert_bytes_lenient(&mut self, bytes: &[u8]) -> bool {
        match parse_class_methods(bytes) {
            Ok(parsed) => self.insert(parsed).is_ok(),
            Err(_) => false,
        }
    }

    /// True if `actual` is a subclass of or implements `target` inside the pool
    /// or the extracted shim surface.
    pub fn is_assignable(&self, actual: &str, target: &str) -> bool {
        if actual == target || target == "java/lang/Object" {
            return true;
        }
        let mut visited: BTreeSet<&str> = BTreeSet::new();
        let mut queue: std::collections::VecDeque<&str> = std::collections::VecDeque::new();
        queue.push_back(actual);
        while let Some(cur) = queue.pop_front() {
            if !visited.insert(cur) {
                continue;
            }
            if cur == target || shim_surface().is_assignable(cur, target) {
                return true;
            }
            if let Some(cls) = self.classes.get(cur) {
                if !cls.super_class.is_empty() {
                    queue.push_back(&cls.super_class);
                }
                for iface in &cls.interfaces {
                    queue.push_back(iface.as_str());
                }
            }
        }
        false
    }

    /// JVMS §5.4.3.3 method owner lookup along `owner`'s superclass chain and
    /// superinterfaces inside this pool.
    pub fn resolve_method_owner(
        &self,
        owner: &str,
        name: &str,
        descriptor: &str,
    ) -> Option<String> {
        let mut cur = Some(owner);
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        while let Some(cls_name) = cur {
            if !seen.insert(cls_name) {
                break;
            }
            let cls = self.classes.get(cls_name)?;
            if cls
                .methods
                .iter()
                .any(|m| m.name == name && m.descriptor == descriptor)
            {
                return Some(cls.class_name.clone());
            }
            cur = (!cls.super_class.is_empty()).then_some(cls.super_class.as_str());
        }
        // Fallback to interface default methods in BFS order.
        let mut queue: std::collections::VecDeque<&str> = std::collections::VecDeque::new();
        let mut visited: BTreeSet<&str> = BTreeSet::new();
        queue.push_back(owner);
        while let Some(cls_name) = queue.pop_front() {
            if !visited.insert(cls_name) {
                continue;
            }
            if let Some(cls) = self.classes.get(cls_name) {
                if cls
                    .methods
                    .iter()
                    .any(|m| m.name == name && m.descriptor == descriptor)
                {
                    return Some(cls.class_name.clone());
                }
                if !cls.super_class.is_empty() {
                    queue.push_back(&cls.super_class);
                }
                for iface in &cls.interfaces {
                    queue.push_back(iface.as_str());
                }
            }
        }
        None
    }

    /// Return every concrete class in this pool assignable to `owner` that
    /// declares a concrete `(name, descriptor)` method with `Code`.
    pub(super) fn concrete_overrides(&self, owner: &str, name: &str, descriptor: &str) -> Vec<String> {
        let mut out = Vec::new();
        for cls in self.classes.values() {
            if self.is_assignable(&cls.class_name, owner)
                && cls
                    .methods
                    .iter()
                    .any(|m| m.name == name && m.descriptor == descriptor)
            {
                out.push(cls.class_name.clone());
            }
        }
        out
    }

    /// Verify `(class_name, name, descriptor)` and its **entire** reachable
    /// multi-class method closure (static helpers, constructors, private/super
    /// calls, cross-class lambdas, and every concrete virtual/interface
    /// override). Fails closed if any reachable callee fails verification.
    pub fn verify_method_closure(
        &self,
        class_name: &str,
        name: &str,
        descriptor: &str,
    ) -> Result<VerifiedMethod, VmError> {
        let entry_owner = self
            .resolve_method_owner(class_name, name, descriptor)
            .ok_or_else(|| VmError::MethodNotFound(format!("{class_name}.{name}{descriptor}")))?;
        let mut worklist: std::collections::VecDeque<(String, String, String)> =
            std::collections::VecDeque::new();
        let mut verified: BTreeMap<(String, String, String), VerifiedMethod> = BTreeMap::new();
        let root_key = (entry_owner, name.to_string(), descriptor.to_string());
        worklist.push_back(root_key.clone());

        while let Some(key) = worklist.pop_front() {
            if verified.contains_key(&key) {
                continue;
            }
            if verified.len() >= MAX_CLOSURE_METHODS {
                return Err(VmError::LimitExceeded(
                    "VerifiedClassPool transitive closure method limit",
                ));
            }
            let cls = self
                .classes
                .get(&key.0)
                .ok_or_else(|| VmError::MethodNotFound(format!("{}.{}{}", key.0, key.1, key.2)))?;
            let mut visiting = BTreeSet::new();
            let vm = verify_with_profile_inner(
                cls,
                &key.1,
                &key.2,
                WidenProfile::Wide,
                &mut visiting,
                Some(self),
            )?;

            // Enqueue every transitive pool call & cross-class lambda target.
            let mut enqueue_insns = |insns: &[Insn]| -> Result<(), VmError> {
                for (insn_idx, insn) in insns.iter().enumerate() {
                    if is_dead_client_dist_executor_lambda(insns, insn_idx) {
                        continue;
                    }
                    match insn {
                        Insn::InvokePoolMethod {
                            kind,
                            owner,
                            name,
                            descriptor,
                            ..
                        } => match kind {
                            PoolCallKind::Static | PoolCallKind::Special => {
                                let resolved = self
                                    .resolve_method_owner(owner, name, descriptor)
                                    .ok_or_else(|| {
                                        VmError::MethodNotFound(format!(
                                            "{owner}.{name}{descriptor}"
                                        ))
                                    })?;
                                let target_key = (resolved, name.clone(), descriptor.clone());
                                if !verified.contains_key(&target_key) {
                                    worklist.push_back(target_key);
                                }
                            }
                            PoolCallKind::Virtual | PoolCallKind::Interface => {
                                let mut found_any = false;
                                if let Some(base) = self.resolve_method_owner(owner, name, descriptor)
                                {
                                    found_any = true;
                                    let target_key = (base, name.clone(), descriptor.clone());
                                    if !verified.contains_key(&target_key) {
                                        worklist.push_back(target_key);
                                    }
                                }
                                for sub in self.concrete_overrides(owner, name, descriptor) {
                                    found_any = true;
                                    let target_key = (sub, name.clone(), descriptor.clone());
                                    if !verified.contains_key(&target_key) {
                                        worklist.push_back(target_key);
                                    }
                                }
                                let is_ann_member = self.classes.get(owner).is_some_and(|c| {
                                    c.annotation_methods
                                        .iter()
                                        .any(|(n, d)| n == name && d == descriptor)
                                });
                                if !found_any && !is_ann_member {
                                    return Err(VmError::UnknownHostCall {
                                        offset: 0,
                                        class: owner.clone(),
                                        method: name.clone(),
                                        descriptor: descriptor.clone(),
                                    });
                                }
                            }
                        },
                        Insn::MakeLambda {
                            impl_owner,
                            impl_name,
                            impl_descriptor,
                            ..
                        } => {
                            if let Some(resolved) =
                                self.resolve_method_owner(impl_owner, impl_name, impl_descriptor)
                            {
                                let target_key =
                                    (resolved, impl_name.clone(), impl_descriptor.clone());
                                if !verified.contains_key(&target_key) {
                                    worklist.push_back(target_key);
                                }
                            }
                        }
                        Insn::PureJdkCall(PureJdkOp::ServiceLoaderLoad) => {
                            // Fail-closed: transitively verify every registered
                            // `META-INF/services` provider's `<init>()V` (and
                            // `<clinit>()V` when present) inside this pool.
                            for providers in self.service_providers.values() {
                                for impl_cls in providers {
                                    let resolved = self
                                        .resolve_method_owner(impl_cls, "<init>", "()V")
                                        .ok_or_else(|| {
                                            VmError::MethodNotFound(format!(
                                                "{impl_cls}.<init>()V"
                                            ))
                                        })?;
                                    let init_key = (
                                        resolved,
                                        "<init>".to_string(),
                                        "()V".to_string(),
                                    );
                                    if !verified.contains_key(&init_key) {
                                        worklist.push_back(init_key);
                                    }
                                    if let Some(clinit_owner) =
                                        self.resolve_method_owner(impl_cls, "<clinit>", "()V")
                                    {
                                        let clinit_key = (
                                            clinit_owner,
                                            "<clinit>".to_string(),
                                            "()V".to_string(),
                                        );
                                        if !verified.contains_key(&clinit_key) {
                                            worklist.push_back(clinit_key);
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Ok(())
            };
            enqueue_insns(&vm.insns)?;
            for lam in vm.lambda_targets.values() {
                enqueue_insns(&lam.insns)?;
            }
            verified.insert(key, vm);
        }

        let hierarchy: BTreeMap<String, (Option<String>, Vec<String>)> = self
            .classes
            .iter()
            .map(|(k, c)| {
                (
                    k.clone(),
                    (
                        (!c.super_class.is_empty()).then(|| c.super_class.clone()),
                        c.interfaces.clone(),
                    ),
                )
            })
            .collect();
        let mut class_annotations: BTreeMap<
            String,
            BTreeMap<String, BTreeMap<String, AnnotationValue>>,
        > = BTreeMap::new();
        let mut annotation_defaults: BTreeMap<(String, String), AnnotationValue> = BTreeMap::new();
        for (cls_name, cls) in &self.classes {
            if !cls.class_annotations.is_empty() {
                class_annotations.insert(cls_name.clone(), cls.class_annotations.clone());
            }
            for (elem, val) in &cls.annotation_defaults {
                annotation_defaults.insert((cls_name.clone(), elem.clone()), val.clone());
            }
        }
        let mut root = verified
            .get(&root_key)
            .cloned()
            .ok_or_else(|| VmError::MethodNotFound(format!("{class_name}.{name}{descriptor}")))?;
        let closure = std::sync::Arc::new(VerifiedPoolClosure {
            methods: verified,
            hierarchy,
            service_providers: self.service_providers.clone(),
            resources: self.resources.clone(),
            class_annotations,
            annotation_defaults,
            unverified_overrides: BTreeSet::new(),
            frozen_statics: self.frozen_statics.clone(),
            tier3_clinit_owners: BTreeSet::new(),
        });
        root.pool_closure = Some(closure);
        Ok(root)
    }

    /// Per-method hybrid verification (Wave 6 + Step B Pillar 1 & 2):
    /// verifies `(class_name, name, descriptor)` and its reachable closure.
    ///
    /// - Polymorphic `Virtual`/`Interface` and `ServiceLoader` sites succeed when
    ///   at least one concrete implementation verifies in Tier-2; unverified
    ///   runtime receivers roll back all hook-local writes and return
    ///   [`VmError::Tier3DispatchFallback`].
    /// - Pillar 1 (CFG-proven cold-branch deoptimization): if a pool call or
    ///   lambda target fails Tier-2 verification, the caller still verifies iff
    ///   intra-procedural CFG reachability proves a clean path from `pc = 0` to
    ///   a normal `*return` avoiding all bad sites (never following exception
    ///   handlers). Every such cold site is rewritten in place to
    ///   [`Insn::Tier3CallTrap`], which rolls back all writes and returns
    ///   [`VmError::Tier3DispatchFallback`] if ever reached at runtime. Direct
    ///   forbidden/IO/reflection/Unsafe instructions inside a method itself are
    ///   NEVER trapped and always fail closed.
    /// - Pillar 2 (absent optional-mod / cross-loader isolation): normal-descriptor
    ///   methods with [`Insn::AbsentOptionalDepTrap`] verify iff a clean path to
    ///   normal return avoids every trap; unconditional absent-dep methods fail
    ///   verification (and callers guarding them behind a branch trap cleanly).
    pub fn verify_method_hybrid(
        &self,
        class_name: &str,
        name: &str,
        descriptor: &str,
    ) -> Result<VerifiedMethod, VmError> {
        let entry_owner = self
            .resolve_method_owner(class_name, name, descriptor)
            .ok_or_else(|| VmError::MethodNotFound(format!("{class_name}.{name}{descriptor}")))?;
        let root_key = (entry_owner, name.to_string(), descriptor.to_string());

        let mut worklist: std::collections::VecDeque<(String, String, String)> =
            std::collections::VecDeque::new();
        let mut discovered: BTreeSet<(String, String, String)> = BTreeSet::new();
        let mut verified: BTreeMap<(String, String, String), VerifiedMethod> = BTreeMap::new();
        let mut entry_trapped: BTreeSet<(String, String, String)> = BTreeSet::new();
        let mut failed_reasons: BTreeMap<(String, String, String), VmError> = BTreeMap::new();

        discovered.insert(root_key.clone());
        worklist.push_back(root_key.clone());

        // Phase 1: discover and individually verify all reachable pool methods.
        while let Some(key) = worklist.pop_front() {
            if verified.len() >= MAX_CLOSURE_METHODS {
                return Err(VmError::LimitExceeded(
                    "VerifiedClassPool hybrid closure method limit",
                ));
            }
            let Some(cls) = self.classes.get(&key.0) else {
                failed_reasons.insert(
                    key.clone(),
                    VmError::MethodNotFound(format!("{}.{}{}", key.0, key.1, key.2)),
                );
                continue;
            };
            let mut visiting = BTreeSet::new();
            let vm = match verify_with_profile_inner(
                cls,
                &key.1,
                &key.2,
                WidenProfile::Wide,
                &mut visiting,
                Some(self),
            ) {
                Ok(v) => v,
                Err(err) => {
                    failed_reasons.insert(key, err);
                    continue;
                }
            };

            let is_entry_trap = vm.insns.len() == 1
                && matches!(
                    vm.insns[0],
                    Insn::ClientOnlyTrap { .. } | Insn::AbsentOptionalDepTrap { .. }
                )
                && (descriptor_mentions_client_only_with_pool(&key.2, Some(self))
                    || descriptor_mentions_absent_optional_dep(&key.2, self)
                    || self.is_client_only_class(&key.0)
                    || cls
                        .methods
                        .iter()
                        .find(|m| m.name == key.1 && m.descriptor == key.2)
                        .is_some_and(|m| method_has_client_only_annotation(&m.annotations)));

            if is_entry_trap {
                entry_trapped.insert(key.clone());
            } else {
                // Pillar 2: a normal-descriptor method that unconditionally hits an
                // AbsentOptionalDepTrap (no clean path to normal return) fails closed.
                let absent_pcs: BTreeSet<usize> = vm
                    .insns
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, insn)| {
                        matches!(insn, Insn::AbsentOptionalDepTrap { .. }).then_some(idx)
                    })
                    .collect();
                if let Some(&first_idx) = absent_pcs.iter().next() {
                    if !has_clean_path_to_return(&vm.insns, &absent_pcs) {
                        let err = match &vm.insns[first_idx] {
                            Insn::AbsentOptionalDepTrap { owner, member, .. } => {
                                VmError::AbsentOptionalDepOnServer {
                                    owner: owner.clone(),
                                    member: member.clone(),
                                }
                            }
                            _ => VmError::AbsentOptionalDepOnServer {
                                owner: key.0.clone(),
                                member: format!("{}{}", key.1, key.2),
                            },
                        };
                        failed_reasons.insert(key, err);
                        continue;
                    }
                }
            }

            let mut enqueue_insns = |insns: &[Insn]| {
                for (insn_idx, insn) in insns.iter().enumerate() {
                    if is_dead_client_dist_executor_lambda(insns, insn_idx) {
                        continue;
                    }
                    match insn {
                        Insn::InvokePoolMethod {
                            kind,
                            owner,
                            name,
                            descriptor,
                            ..
                        } => match kind {
                            PoolCallKind::Static | PoolCallKind::Special => {
                                if let Some(resolved) =
                                    self.resolve_method_owner(owner, name, descriptor)
                                {
                                    let tk = (resolved, name.clone(), descriptor.clone());
                                    if discovered.insert(tk.clone()) {
                                        worklist.push_back(tk);
                                    }
                                }
                            }
                            PoolCallKind::Virtual | PoolCallKind::Interface => {
                                if let Some(base) =
                                    self.resolve_method_owner(owner, name, descriptor)
                                {
                                    let tk = (base, name.clone(), descriptor.clone());
                                    if discovered.insert(tk.clone()) {
                                        worklist.push_back(tk);
                                    }
                                }
                                for sub in self.concrete_overrides(owner, name, descriptor) {
                                    let tk = (sub, name.clone(), descriptor.clone());
                                    if discovered.insert(tk.clone()) {
                                        worklist.push_back(tk);
                                    }
                                }
                            }
                        },
                        Insn::MakeLambda {
                            impl_owner,
                            impl_name,
                            impl_descriptor,
                            ..
                        } => {
                            if let Some(resolved) =
                                self.resolve_method_owner(impl_owner, impl_name, impl_descriptor)
                            {
                                let tk = (resolved, impl_name.clone(), impl_descriptor.clone());
                                if discovered.insert(tk.clone()) {
                                    worklist.push_back(tk);
                                }
                            }
                        }
                        Insn::PureJdkCall(PureJdkOp::ServiceLoaderLoad)
                        | Insn::PureJdkCall(PureJdkOp::RuntimeStd(
                            RuntimeStdOp::ServiceLoaderLoad2,
                        )) => {
                            for providers in self.service_providers.values() {
                                for impl_cls in providers {
                                    if is_client_only_internal_class(impl_cls) {
                                        continue;
                                    }
                                    if let Some(resolved) =
                                        self.resolve_method_owner(impl_cls, "<init>", "()V")
                                    {
                                        let tk =
                                            (resolved, "<init>".to_string(), "()V".to_string());
                                        if discovered.insert(tk.clone()) {
                                            worklist.push_back(tk);
                                        }
                                    }
                                    if let Some(clinit_owner) =
                                        self.resolve_method_owner(impl_cls, "<clinit>", "()V")
                                    {
                                        let ck = (
                                            clinit_owner,
                                            "<clinit>".to_string(),
                                            "()V".to_string(),
                                        );
                                        if discovered.insert(ck.clone()) {
                                            worklist.push_back(ck);
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            };
            enqueue_insns(&vm.insns);
            for lam in vm.lambda_targets.values() {
                enqueue_insns(&lam.insns);
            }
            verified.insert(key, vm);
        }

        // Helper: find every bad call/lambda/absent-dep instruction index in `insns`
        // given the current set of surviving `verified` methods.
        let collect_bad_sites = |insns: &[Insn],
                                 is_entry_trap: bool,
                                 bad_lambda_keys: &BTreeSet<(String, String)>,
                                 verified: &BTreeMap<(String, String, String), VerifiedMethod>,
                                 failed_reasons: &BTreeMap<(String, String, String), VmError>|
         -> BTreeMap<usize, (String, String, String, Option<VmError>)> {
            let mut bad: BTreeMap<usize, (String, String, String, Option<VmError>)> =
                BTreeMap::new();
            for (idx, insn) in insns.iter().enumerate() {
                if is_dead_client_dist_executor_lambda(insns, idx) {
                    continue;
                }
                match insn {
                    Insn::InvokePoolMethod {
                        kind,
                        owner,
                        name,
                        descriptor,
                        ..
                    } => match kind {
                        PoolCallKind::Static | PoolCallKind::Special => {
                            let resolved = self.resolve_method_owner(owner, name, descriptor);
                            match resolved {
                                Some(res) => {
                                    let tk = (res, name.clone(), descriptor.clone());
                                    if !verified.contains_key(&tk) {
                                        let err = failed_reasons.get(&tk).cloned();
                                        bad.insert(idx, (tk.0, tk.1, tk.2, err));
                                    }
                                }
                                None => {
                                    bad.insert(
                                        idx,
                                        (
                                            owner.clone(),
                                            name.clone(),
                                            descriptor.clone(),
                                            Some(VmError::MethodNotFound(format!(
                                                "{owner}.{name}{descriptor}"
                                            ))),
                                        ),
                                    );
                                }
                            }
                        }
                        PoolCallKind::Virtual | PoolCallKind::Interface => {
                            let mut candidates: Vec<(String, String, String)> = Vec::new();
                            if let Some(base) = self.resolve_method_owner(owner, name, descriptor) {
                                candidates.push((base, name.clone(), descriptor.clone()));
                            }
                            for sub in self.concrete_overrides(owner, name, descriptor) {
                                let tk = (sub, name.clone(), descriptor.clone());
                                if !candidates.contains(&tk) {
                                    candidates.push(tk);
                                }
                            }
                            let is_ann_member = self.classes.get(owner).is_some_and(|c| {
                                c.annotation_methods
                                    .iter()
                                    .any(|(n, d)| n == name && d == descriptor)
                            });
                            if candidates.is_empty() && !is_ann_member {
                                bad.insert(
                                    idx,
                                    (
                                        owner.clone(),
                                        name.clone(),
                                        descriptor.clone(),
                                        Some(VmError::UnknownHostCall {
                                            offset: 0,
                                            class: owner.clone(),
                                            method: name.clone(),
                                            descriptor: descriptor.clone(),
                                        }),
                                    ),
                                );
                            } else if !candidates.is_empty()
                                && !candidates.iter().any(|c| verified.contains_key(c))
                            {
                                let first = &candidates[0];
                                let err = failed_reasons.get(first).cloned().or_else(|| {
                                    Some(VmError::Tier3DispatchFallback {
                                        class: first.0.clone(),
                                        method: first.1.clone(),
                                        descriptor: first.2.clone(),
                                    })
                                });
                                bad.insert(
                                    idx,
                                    (first.0.clone(), first.1.clone(), first.2.clone(), err),
                                );
                            }
                        }
                    },
                    Insn::MakeLambda {
                        impl_owner,
                        impl_name,
                        impl_descriptor,
                        ..
                    } => {
                        if bad_lambda_keys
                            .contains(&(impl_name.clone(), impl_descriptor.clone()))
                        {
                            bad.insert(
                                idx,
                                (
                                    impl_owner.clone(),
                                    impl_name.clone(),
                                    impl_descriptor.clone(),
                                    None,
                                ),
                            );
                        } else if let Some(resolved) =
                            self.resolve_method_owner(impl_owner, impl_name, impl_descriptor)
                        {
                            let tk = (resolved, impl_name.clone(), impl_descriptor.clone());
                            if !verified.contains_key(&tk) {
                                let err = failed_reasons.get(&tk).cloned();
                                bad.insert(idx, (tk.0, tk.1, tk.2, err));
                            }
                        }
                    }
                    Insn::PureJdkCall(PureJdkOp::ServiceLoaderLoad)
                    | Insn::PureJdkCall(PureJdkOp::RuntimeStd(
                        RuntimeStdOp::ServiceLoaderLoad2,
                    )) => {
                        let mut provider_inits: Vec<(String, String, String)> = Vec::new();
                        for providers in self.service_providers.values() {
                            for impl_cls in providers {
                                if is_client_only_internal_class(impl_cls) {
                                    continue;
                                }
                                if let Some(resolved) =
                                    self.resolve_method_owner(impl_cls, "<init>", "()V")
                                {
                                    provider_inits.push((
                                        resolved,
                                        "<init>".to_string(),
                                        "()V".to_string(),
                                    ));
                                }
                            }
                        }
                        if !provider_inits.is_empty()
                            && !provider_inits.iter().any(|c| verified.contains_key(c))
                        {
                            let first = &provider_inits[0];
                            let err = failed_reasons.get(first).cloned().or_else(|| {
                                Some(VmError::Tier3DispatchFallback {
                                    class: first.0.clone(),
                                    method: first.1.clone(),
                                    descriptor: first.2.clone(),
                                })
                            });
                            bad.insert(
                                idx,
                                (first.0.clone(), first.1.clone(), first.2.clone(), err),
                            );
                        }
                    }
                    Insn::AbsentOptionalDepTrap { owner, member, .. } if !is_entry_trap => {
                        bad.insert(
                            idx,
                            (
                                owner.clone(),
                                member.clone(),
                                String::new(),
                                Some(VmError::AbsentOptionalDepOnServer {
                                    owner: owner.clone(),
                                    member: member.clone(),
                                }),
                            ),
                        );
                    }
                    _ => {}
                }
            }
            bad
        };

        // Phase 2: monotonic shrinking fixed point (Pillar 1 CFG-proven cold-branch deopt).
        // Any method whose bad sites block EVERY normal path from pc=0 to *return is evicted;
        // methods with a proven clean server path survive and will have their cold bad sites
        // rewritten to Insn::Tier3CallTrap in Phase 3.
        loop {
            let mut to_evict: Vec<((String, String, String), VmError)> = Vec::new();
            let empty_bad_lambdas: BTreeSet<(String, String)> = BTreeSet::new();
            for (key, vm) in &verified {
                let is_entry = entry_trapped.contains(key);
                let mut bad_lambdas: BTreeSet<(String, String)> = BTreeSet::new();
                for (lkey, lam) in &vm.lambda_targets {
                    let lbad = collect_bad_sites(
                        &lam.insns,
                        false,
                        &empty_bad_lambdas,
                        &verified,
                        &failed_reasons,
                    );
                    if !lbad.is_empty() {
                        let lbad_pcs: BTreeSet<usize> = lbad.keys().copied().collect();
                        if !has_clean_path_to_return(&lam.insns, &lbad_pcs) {
                            bad_lambdas.insert(lkey.clone());
                        }
                    }
                }
                let bad = collect_bad_sites(
                    &vm.insns,
                    is_entry,
                    &bad_lambdas,
                    &verified,
                    &failed_reasons,
                );
                if !bad.is_empty() {
                    let bad_pcs: BTreeSet<usize> = bad.keys().copied().collect();
                    if !has_clean_path_to_return(&vm.insns, &bad_pcs) {
                        if let Some((_, (c, m, d, opt_err))) = bad.into_iter().next() {
                            let err = opt_err.unwrap_or(VmError::Tier3DispatchFallback {
                                class: c,
                                method: m,
                                descriptor: d,
                            });
                            to_evict.push((key.clone(), err));
                        }
                    }
                }
            }
            if to_evict.is_empty() {
                break;
            }
            for (key, err) in to_evict {
                verified.remove(&key);
                failed_reasons.entry(key).or_insert(err);
            }
        }

        if !verified.contains_key(&root_key) {
            return Err(failed_reasons.remove(&root_key).unwrap_or(
                VmError::Tier3DispatchFallback {
                    class: root_key.0,
                    method: root_key.1,
                    descriptor: root_key.2,
                },
            ));
        }

        // Phase 3: rewrite all surviving cold bad call/lambda sites in-place to Insn::Tier3CallTrap.
        let rewrite_cold_traps = |insns: &mut [Insn],
                                  bad: &BTreeMap<usize, (String, String, String, Option<VmError>)>| {
            for (&idx, (c, m, d, _)) in bad {
                if matches!(insns[idx], Insn::AbsentOptionalDepTrap { .. }) {
                    continue;
                }
                let (pops, net_slots) = insns[idx].stack_effect();
                let push_slots = (pops as i32 + net_slots).max(0) as usize;
                let (elem_pops, elem_net) = insns[idx]
                    .element_effect()
                    .unwrap_or((pops, net_slots));
                let elem_push = (elem_pops as i32 + elem_net).max(0) as usize;
                insns[idx] = Insn::Tier3CallTrap {
                    class: c.clone(),
                    method: m.clone(),
                    descriptor: d.clone(),
                    pops,
                    push_slots,
                    elem_pops,
                    elem_push,
                };
            }
        };
        let verified_snapshot: BTreeMap<(String, String, String), VerifiedMethod> =
            verified.clone();
        let empty_bad_lambdas: BTreeSet<(String, String)> = BTreeSet::new();
        for (key, vm) in &mut verified {
            let is_entry = entry_trapped.contains(key);
            let mut bad_lambdas: BTreeSet<(String, String)> = BTreeSet::new();
            for (lkey, lam) in &mut vm.lambda_targets {
                let lbad = collect_bad_sites(
                    &lam.insns,
                    false,
                    &empty_bad_lambdas,
                    &verified_snapshot,
                    &failed_reasons,
                );
                if !lbad.is_empty() {
                    let lbad_pcs: BTreeSet<usize> = lbad.keys().copied().collect();
                    if !has_clean_path_to_return(&lam.insns, &lbad_pcs) {
                        bad_lambdas.insert(lkey.clone());
                    } else {
                        rewrite_cold_traps(&mut lam.insns, &lbad);
                    }
                }
            }
            let bad = collect_bad_sites(
                &vm.insns,
                is_entry,
                &bad_lambdas,
                &verified_snapshot,
                &failed_reasons,
            );
            if !bad.is_empty() {
                rewrite_cold_traps(&mut vm.insns, &bad);
            }
        }
        let failed_poly: BTreeSet<(String, String, String)> =
            failed_reasons.keys().cloned().collect();

        let hierarchy: BTreeMap<String, (Option<String>, Vec<String>)> = self
            .classes
            .iter()
            .map(|(k, c)| {
                (
                    k.clone(),
                    (
                        (!c.super_class.is_empty()).then(|| c.super_class.clone()),
                        c.interfaces.clone(),
                    ),
                )
            })
            .collect();
        let mut class_annotations: BTreeMap<
            String,
            BTreeMap<String, BTreeMap<String, AnnotationValue>>,
        > = BTreeMap::new();
        let mut annotation_defaults: BTreeMap<(String, String), AnnotationValue> = BTreeMap::new();
        for (cls_name, cls) in &self.classes {
            if !cls.class_annotations.is_empty() {
                class_annotations.insert(cls_name.clone(), cls.class_annotations.clone());
            }
            for (elem, val) in &cls.annotation_defaults {
                annotation_defaults.insert((cls_name.clone(), elem.clone()), val.clone());
            }
        }
        let mut root = verified
            .get(&root_key)
            .cloned()
            .ok_or_else(|| VmError::MethodNotFound(format!("{class_name}.{name}{descriptor}")))?;
        // Identify any foreign pool classes referenced via `GetPoolStatic` whose `<clinit>()V`
        // fails Tier-2 verification, so runtime reads without a seeded `frozen_statics` entry
        // fail closed with `VmError::Tier3DispatchFallback`.
        let mut tier3_clinit_owners: BTreeSet<String> = BTreeSet::new();
        for (f_cls, f_name, f_desc) in &failed_poly {
            if f_name == "<clinit>" && f_desc == "()V" {
                tier3_clinit_owners.insert(f_cls.clone());
            }
        }
        let mut checked_clinit: BTreeSet<String> = BTreeSet::new();
        for vm in verified.values() {
            for insn in &vm.insns {
                if let Insn::GetPoolStatic { owner, .. } = insn {
                    if checked_clinit.insert(owner.clone()) {
                        if let Some(c) = self.classes.get(owner) {
                            if c.methods
                                .iter()
                                .any(|m| m.name == "<clinit>" && m.descriptor == "()V")
                            {
                                let mut vis = BTreeSet::new();
                                if verify_with_profile_inner(
                                    c,
                                    "<clinit>",
                                    "()V",
                                    WidenProfile::Wide,
                                    &mut vis,
                                    Some(self),
                                )
                                .is_err()
                                {
                                    tier3_clinit_owners.insert(owner.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
        let closure = std::sync::Arc::new(VerifiedPoolClosure {
            methods: verified,
            hierarchy,
            service_providers: self.service_providers.clone(),
            resources: self.resources.clone(),
            class_annotations,
            annotation_defaults,
            unverified_overrides: failed_poly,
            frozen_statics: self.frozen_statics.clone(),
            tier3_clinit_owners,
        });
        root.pool_closure = Some(closure);
        Ok(root)
    }
}
