// SPDX-License-Identifier: LGPL-3.0-or-later
// Test module `wire_mods_tests` (first half).
/// Suite-enabled tests: real jars, real `.class` bytecode, real wire frames.
/// The class/ZIP fixtures below are hand-assembled JVMS §4 and APPNOTE
/// bytes, the same proven builder shapes as `mixin_jar_scan.rs` — no `javac`,
/// no external JARs, no crates.
#[cfg(all(test, feature = "mod-suite"))]
mod wire_mods_tests {
    use super::*;
    use crate::block_registry::live_mod_block_registry_slot;
    use mod_adapter_core::auto_adapter::auto_adapt_jar_bytes;
    use mod_adapter_core::class_mixin_scanner::{scan_jar_mixins_with_options, JarScanOptions};
    use mod_adapter_core::fallback::REASON_SUPERSEDED;
    use mod_adapter_core::mixin_lifter::{
        InjectPoint, MixinAnnotationKind, MixinLiftVerdict, StandardEventHook,
    };
    use std::io::Read;

    /// Snapshot of the active subscriptions in boot-scan order, for tests.
    fn live_mod_dispatch_hook(hook: StandardEventHook) -> Vec<(String, LiftedBinding)> {
        live_mod_suite()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .hook_bindings(hook)
            .cloned()
            .collect()
    }

    pub(crate) fn fresh_suite() {
        {
            let suite = live_mod_suite();
            let mut guard = suite.lock().unwrap_or_else(|e| e.into_inner());
            *guard = LiveModSuite::new();
            // Recover the replaced test fixture, not production lock failures.
            suite.clear_poison();
        }
        // The published JAR-first block table belongs to the suite lifetime that
        // scanned it; a fresh suite must not inherit another test's table.
        *live_mod_block_registry_slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        crate::block_registry::mod_registry_test_support::reset_item_registry();
        crate::block_registry::block_registry_test_support::reset_dense_registry();
        live_cap_reset();
        live_mod_refresh_hook_gate();
    }

    // ---------- JVM .class file builder (same shape as mixin_jar_scan) ----------

    enum CpItem {
        Utf8(Vec<u8>),
        Class(u16),
        Int(i32),
    }

    struct Cp {
        items: Vec<CpItem>,
        utf8: HashMap<Vec<u8>, u16>,
        class: HashMap<Vec<u8>, u16>,
        ints: HashMap<i32, u16>,
    }

    impl Cp {
        fn new() -> Self {
            Self {
                items: Vec::new(),
                utf8: HashMap::new(),
                class: HashMap::new(),
                ints: HashMap::new(),
            }
        }

        fn push(&mut self, item: CpItem) -> u16 {
            let index = (self.items.len() + 1) as u16;
            self.items.push(item);
            index
        }

        fn utf8(&mut self, s: &str) -> u16 {
            if let Some(&i) = self.utf8.get(s.as_bytes()) {
                return i;
            }
            let index = self.push(CpItem::Utf8(s.as_bytes().to_vec()));
            self.utf8.insert(s.as_bytes().to_vec(), index);
            index
        }

        fn utf8_idx(&self, s: &str) -> u16 {
            self.utf8[s.as_bytes()]
        }

        fn class(&mut self, internal_name: &str) -> u16 {
            if let Some(&i) = self.class.get(internal_name.as_bytes()) {
                return i;
            }
            let name_index = self.utf8(internal_name);
            let index = self.push(CpItem::Class(name_index));
            self.class.insert(internal_name.as_bytes().to_vec(), index);
            index
        }

        fn class_idx(&self, internal_name: &str) -> u16 {
            self.class[internal_name.as_bytes()]
        }

        fn int(&mut self, v: i32) -> u16 {
            if let Some(&i) = self.ints.get(&v) {
                return i;
            }
            let index = self.push(CpItem::Int(v));
            self.ints.insert(v, index);
            index
        }

        fn int_idx(&self, v: i32) -> u16 {
            self.ints[&v]
        }

        fn count(&self) -> u16 {
            (self.items.len() + 1) as u16
        }

        fn encode(&self) -> Vec<u8> {
            let mut out = Vec::new();
            for item in &self.items {
                match item {
                    CpItem::Utf8(bytes) => {
                        out.push(1);
                        out.extend((bytes.len() as u16).to_be_bytes());
                        out.extend(bytes);
                    }
                    CpItem::Class(name_index) => {
                        out.push(7);
                        out.extend(name_index.to_be_bytes());
                    }
                    CpItem::Int(v) => {
                        out.push(3);
                        out.extend(v.to_be_bytes());
                    }
                }
            }
            out
        }
    }

    /// One annotation `element_value` for the fixture builder.
    pub(crate) enum Ev {
        S(String),
        Z(bool),
        Cls(String),
        Ann(Box<Ann>),
        Arr(Vec<Ev>),
    }

    /// One `annotation` structure plus the attribute it belongs in.
    pub(crate) struct Ann {
        desc: String,
        elems: Vec<(String, Ev)>,
        invisible: bool,
    }

    pub(crate) fn ann(desc: &str, elems: Vec<(&str, Ev)>, invisible: bool) -> Ann {
        Ann {
            desc: desc.to_string(),
            elems: elems.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
            invisible,
        }
    }

    pub(crate) fn ev_s(v: &str) -> Ev {
        Ev::S(v.to_string())
    }

    pub(crate) fn ev_cls(internal: &str) -> Ev {
        Ev::Cls(internal.to_string())
    }

    fn write_ev(out: &mut Vec<u8>, cp: &mut Cp, ev: &Ev) {
        match ev {
            Ev::S(v) => {
                out.push(b's');
                out.extend(cp.utf8(v).to_be_bytes());
            }
            Ev::Z(b) => {
                out.push(b'Z');
                out.extend(cp.int(i32::from(*b)).to_be_bytes());
            }
            Ev::Cls(name) => {
                out.push(b'c');
                out.extend(cp.class(name).to_be_bytes());
            }
            Ev::Ann(nested) => {
                out.push(b'@');
                write_ann(out, cp, nested);
            }
            Ev::Arr(items) => {
                out.push(b'[');
                out.extend((items.len() as u16).to_be_bytes());
                for item in items {
                    write_ev(out, cp, item);
                }
            }
        }
    }

    fn write_ann(out: &mut Vec<u8>, cp: &mut Cp, ann: &Ann) {
        out.extend(cp.utf8(&ann.desc).to_be_bytes());
        out.extend((ann.elems.len() as u16).to_be_bytes());
        for (name, ev) in &ann.elems {
            out.extend(cp.utf8(name).to_be_bytes());
            write_ev(out, cp, ev);
        }
    }

    /// `Runtime{Visible,Invisible}Annotations` attribute payload for a group
    /// of same-visibility annotations.
    fn anns_payload(cp: &mut Cp, anns: &[&Ann]) -> Vec<u8> {
        let mut payload = (anns.len() as u16).to_be_bytes().to_vec();
        for ann in anns {
            write_ann(&mut payload, cp, ann);
        }
        payload
    }

    pub(crate) struct Meth {
        name: String,
        anns: Vec<Ann>,
    }

    pub(crate) fn meth(name: &str, anns: Vec<Ann>) -> Meth {
        Meth {
            name: name.to_string(),
            anns,
        }
    }

    /// Assemble a complete `.class` file: public class `internal` extending
    /// `java/lang/Object`, one private `int dummy` field carrying a
    /// `ConstantValue` attribute, each method a `()V` stub with a real `Code`
    /// attribute plus its annotation attributes, class-level annotations,
    /// and a `SourceFile` attribute.
    pub(crate) fn build_class(internal: &str, class_anns: Vec<Ann>, methods: Vec<Meth>) -> Vec<u8> {
        let mut cp = Cp::new();
        cp.class(internal);
        cp.class("java/lang/Object");
        for s in [
            "Code",
            "ConstantValue",
            "SourceFile",
            "RuntimeVisibleAnnotations",
            "RuntimeInvisibleAnnotations",
            "dummy",
            "I",
            "()V",
            "Dummy.java",
        ] {
            cp.utf8(s);
        }
        for m in &methods {
            cp.utf8(&m.name);
        }
        cp.int(7);

        let mut method_attrs: Vec<Vec<(u16, Vec<u8>)>> = Vec::new();
        for m in &methods {
            let mut attrs = Vec::new();
            let code = {
                let mut p = Vec::new();
                p.extend(1u16.to_be_bytes());
                p.extend(1u16.to_be_bytes());
                p.extend(1u32.to_be_bytes());
                p.push(0xB1);
                p.extend(0u16.to_be_bytes());
                p.extend(0u16.to_be_bytes());
                p
            };
            attrs.push((cp.utf8("Code"), code));
            let (invisible, visible): (Vec<&Ann>, Vec<&Ann>) =
                m.anns.iter().partition(|a| a.invisible);
            for (name, group) in [
                ("RuntimeInvisibleAnnotations", invisible),
                ("RuntimeVisibleAnnotations", visible),
            ] {
                if !group.is_empty() {
                    attrs.push((cp.utf8(name), anns_payload(&mut cp, &group)));
                }
            }
            method_attrs.push(attrs);
        }
        let (invisible, visible): (Vec<&Ann>, Vec<&Ann>) =
            class_anns.iter().partition(|a| a.invisible);
        let mut class_attrs: Vec<(u16, Vec<u8>)> = Vec::new();
        for (name, group) in [
            ("RuntimeInvisibleAnnotations", invisible),
            ("RuntimeVisibleAnnotations", visible),
        ] {
            if !group.is_empty() {
                class_attrs.push((cp.utf8(name), anns_payload(&mut cp, &group)));
            }
        }
        class_attrs.push((
            cp.utf8("SourceFile"),
            cp.utf8("Dummy.java").to_be_bytes().to_vec(),
        ));

        let mut out = Vec::new();
        out.extend(0xCAFE_BABEu32.to_be_bytes());
        out.extend(0u16.to_be_bytes());
        out.extend(61u16.to_be_bytes());
        out.extend(cp.count().to_be_bytes());
        out.extend(cp.encode());
        out.extend(0x0021u16.to_be_bytes());
        out.extend(cp.class_idx(internal).to_be_bytes());
        out.extend(cp.class_idx("java/lang/Object").to_be_bytes());
        out.extend(0u16.to_be_bytes());

        out.extend(1u16.to_be_bytes());
        out.extend(0x0002u16.to_be_bytes());
        out.extend(cp.utf8_idx("dummy").to_be_bytes());
        out.extend(cp.utf8_idx("I").to_be_bytes());
        out.extend(1u16.to_be_bytes());
        out.extend(cp.utf8_idx("ConstantValue").to_be_bytes());
        out.extend(2u32.to_be_bytes());
        out.extend(cp.int_idx(7).to_be_bytes());

        out.extend((methods.len() as u16).to_be_bytes());
        for (m, attrs) in methods.iter().zip(&method_attrs) {
            out.extend(0x0001u16.to_be_bytes());
            out.extend(cp.utf8_idx(&m.name).to_be_bytes());
            out.extend(cp.utf8_idx("()V").to_be_bytes());
            out.extend((attrs.len() as u16).to_be_bytes());
            for (name_index, payload) in attrs {
                out.extend(name_index.to_be_bytes());
                out.extend((payload.len() as u32).to_be_bytes());
                out.extend(payload);
            }
        }

        out.extend((class_attrs.len() as u16).to_be_bytes());
        for (name_index, payload) in &class_attrs {
            out.extend(name_index.to_be_bytes());
            out.extend((payload.len() as u32).to_be_bytes());
            out.extend(payload);
        }
        out
    }

    // ---------- ZIP/JAR builder (stored members, real central directory) ----------

    fn lmb_crc32(data: &[u8]) -> u32 {
        megu_core::hash::crc32_ieee(data)
    }

    /// Pack `entries` (name → bytes) into a real ZIP archive with stored
    /// (uncompressed) members.
    pub(crate) fn lmb_test_jar(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let name = name.as_bytes();
            let crc = lmb_crc32(data);
            let size = data.len() as u32;
            let offset = out.len() as u32;
            out.extend(0x0403_4B50u32.to_le_bytes());
            out.extend(10u16.to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(crc.to_le_bytes());
            out.extend(size.to_le_bytes());
            out.extend(size.to_le_bytes());
            out.extend((name.len() as u16).to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(name);
            out.extend(*data);
            central.extend(0x0201_4B50u32.to_le_bytes());
            central.extend(20u16.to_le_bytes());
            central.extend(10u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(crc.to_le_bytes());
            central.extend(size.to_le_bytes());
            central.extend(size.to_le_bytes());
            central.extend((name.len() as u16).to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(0u16.to_be_bytes());
            central.extend(0u32.to_le_bytes());
            central.extend(offset.to_le_bytes());
            central.extend(name);
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend(central);
        out.extend(0x0605_4B50u32.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend((entries.len() as u16).to_le_bytes());
        out.extend((entries.len() as u16).to_le_bytes());
        out.extend(cd_size.to_le_bytes());
        out.extend(cd_offset.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out
    }

    // ---------- mixin fixture helpers ----------

    const MIXIN: &str = "Lorg/spongepowered/asm/mixin/Mixin;";
    pub(crate) const INJECT: &str = "Lorg/spongepowered/asm/mixin/injection/Inject;";
    const REDIRECT: &str = "Lorg/spongepowered/asm/mixin/injection/Redirect;";
    const AT: &str = "Lorg/spongepowered/asm/mixin/injection/At;";

    pub(crate) fn at(value: &str) -> Ev {
        Ev::Ann(Box::new(ann(AT, vec![("value", ev_s(value))], true)))
    }

    pub(crate) fn mixin(elems: Vec<(&str, Ev)>) -> Ann {
        ann(MIXIN, elems, true)
    }

    /// A minimal `fabric.mod.json` giving a fixture jar a manifest-declared
    /// mod id — without loader metadata the adapter (correctly) records a
    /// no-manifest blocker and the jar can never leave Tier 3.
    pub(crate) fn lmb_fabric_manifest(mod_id: &str) -> Vec<u8> {
        format!(r#"{{"schemaVersion":1,"id":"{mod_id}","version":"1.0.0","environment":"*"}}"#)
            .into_bytes()
    }

    /// A `@Mixin(target)` class with one `@Inject(method, at = HEAD,
    /// cancellable)` method — the liftable-injection fixture shape. The
    /// manifest declares the package's last segment as the mod id.
    pub(crate) fn lmb_inject_jar(mod_pkg: &str, target: &str, method: &str) -> Vec<u8> {
        let class = build_class(
            &format!("{mod_pkg}/mixin/TestMixin"),
            vec![mixin(vec![("value", Ev::Arr(vec![ev_cls(target)]))])],
            vec![meth(
                "handler",
                vec![ann(
                    INJECT,
                    vec![
                        ("method", ev_s(method)),
                        ("at", at("HEAD")),
                        ("cancellable", Ev::Z(true)),
                    ],
                    true,
                )],
            )],
        );
        let config = format!(
            r#"{{"required":true,"package":"{pkg}.mixin","mixins":["TestMixin"]}}"#,
            pkg = mod_pkg.replace('/', ".")
        );
        let manifest = lmb_fabric_manifest(mod_pkg.rsplit('/').next().unwrap_or(mod_pkg));
        lmb_test_jar(&[
            ("fabric.mod.json", manifest.as_slice()),
            ("test.mixins.json", config.as_bytes()),
            (
                &format!("{mod_pkg}/mixin/TestMixin.class"),
                class.as_slice(),
            ),
        ])
    }

    /// A `@Mixin` class whose injection uses `@Redirect` — always unliftable.
    fn lmb_redirect_jar(mod_pkg: &str, target: &str, method: &str) -> Vec<u8> {
        let class = build_class(
            &format!("{mod_pkg}/mixin/RedirectMixin"),
            vec![mixin(vec![("value", Ev::Arr(vec![ev_cls(target)]))])],
            vec![meth(
                "handler",
                vec![ann(
                    REDIRECT,
                    vec![("method", ev_s(method)), ("at", at("INVOKE"))],
                    true,
                )],
            )],
        );
        let config = format!(
            r#"{{"required":true,"package":"{pkg}.mixin","mixins":["RedirectMixin"]}}"#,
            pkg = mod_pkg.replace('/', ".")
        );
        let manifest = lmb_fabric_manifest(mod_pkg.rsplit('/').next().unwrap_or(mod_pkg));
        lmb_test_jar(&[
            ("fabric.mod.json", manifest.as_slice()),
            ("test.mixins.json", config.as_bytes()),
            (
                &format!("{mod_pkg}/mixin/RedirectMixin.class"),
                class.as_slice(),
            ),
        ])
    }

    /// A culinary jar fixture: one cooking recipe, one cutting recipe, one
    /// item tag, one loot modifier and one food spec.
    pub(crate) fn lmb_culinary_jar(ns: &str) -> Vec<u8> {
        let cooking = format!(
            r#"{{"type":"{ns}:cooking","ingredients":[{{"item":"minecraft:carrot"}}],
                "result":{{"id":"{ns}:test_soup","count":1}},
                "container":{{"item":"minecraft:bowl"}},"cookingtime":200,"experience":0.35}}"#
        );
        let cutting = format!(
            r#"{{"type":"{ns}:cutting","ingredients":[{{"item":"{ns}:test_soup"}}],
                "tool":{{"item":"{ns}:knife"}},
                "result":[{{"item":"{ns}:soup_slice","count":2}}]}}"#
        );
        let tag = r#"{"values":["minecraft:carrot","minecraft:potato"]}"#;
        let loot_mod = format!(
            r#"{{"type":"{ns}:add_item","item":"{ns}:soup_slice","count":1,
                "conditions":[{{"condition":"minecraft:loot_table_id",
                "loot_table_id":"minecraft:chests/village/village_cartographer"}}]}}"#
        );
        let food = r#"{"nutrition":6,"saturation":0.6}"#;
        lmb_test_jar(&[
            (
                &format!("data/{ns}/recipes/test_soup.json"),
                cooking.as_bytes(),
            ),
            (
                &format!("data/{ns}/recipes/test_soup_slice.json"),
                cutting.as_bytes(),
            ),
            (
                &format!("data/{ns}/tags/item/vegetables.json"),
                tag.as_bytes(),
            ),
            (
                &format!("data/{ns}/loot_modifiers/soup_slice.json"),
                loot_mod.as_bytes(),
            ),
            (&format!("data/{ns}/food/test_soup.json"), food.as_bytes()),
        ])
    }

    pub(crate) fn lmb_temp_dir(tag: &str) -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "megu-wire-mods-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn lmb_loot_glm_jar(dep_manifest: &str) -> Vec<u8> {
        let loot = br#"{"type":"minecraft:chest","pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#;
        let global = br#"{"replace":false,"entries":["custom_mod:add_emerald"]}"#;
        let glm = br#"{"type":"neoforge:add_item","item":"minecraft:emerald","count":1}"#;
        let manifest = format!(
            r#"{{"schemaVersion":1,"id":"custom_mod","version":"1.0.0","environment":"*"{dep_manifest}}}"#
        );
        lmb_test_jar(&[
            ("fabric.mod.json", manifest.as_bytes()),
            ("data/minecraft/loot_table/chests/simple_dungeon.json", loot),
            (
                "data/neoforge/loot_modifiers/global_loot_modifiers.json",
                global,
            ),
            ("data/custom_mod/loot_modifiers/add_emerald.json", glm),
            (
                "data/custom_mod/tags/item/m3c_blocked.json",
                br#"{"values":["minecraft:emerald"]}"#,
            ),
        ])
    }

    #[test]
    fn m3c_mod_loot_overlay_glm_and_provenance_are_admitted() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        fresh_suite();
        let dir = lmb_temp_dir("m3c-loot-glm");
        std::fs::write(dir.join("custom-mod-1.jar"), lmb_loot_glm_jar("")).unwrap();
        let mut suite = LiveModSuite::new();
        suite.scan_mods_dir(&dir);
        assert!(suite.admitted_jars.contains("custom-mod-1.jar"));
        assert!(suite
            .loot_tables_raw
            .contains_key("minecraft:chests/simple_dungeon"));
        let has_vanilla =
            crate::chest_loot::vanilla_loot_table_json("minecraft:chests/simple_dungeon").is_some();
        let (expected_action, expected_owner) = if has_vanilla {
            (ProvenanceAction::Overridden, Some("vanilla"))
        } else {
            (ProvenanceAction::Added, None)
        };
        assert!(suite.loot_provenance.records().iter().any(|record| {
            record.domain == DiffDomain::LootTable
                && record.resource_id == "minecraft:chests/simple_dungeon"
                && record.action == expected_action
                && record.source_layer == "custom_mod"
                && record.previous_owner.as_deref() == expected_owner
        }));
        assert!(suite
            .glm_engine
            .active_order()
            .iter()
            .any(|id| id == "custom_mod:add_emerald"));
        suite.active = true;
        *live_mod_suite().lock().unwrap_or_else(|e| e.into_inner()) = suite;
        let drops = apply_live_mod_loot_modifiers(
            "minecraft:chests/simple_dungeon",
            DimId::Overworld,
            Some((1, 64, 1)),
            false,
            None,
            Vec::new(),
            7,
        );
        assert!(drops.iter().any(|(item, count, _)| {
            *count == 1 && matches!(item_to_name(*item), Some("emerald" | "minecraft:emerald"))
        }));
        let diff = live_provenance_diff_json();
        assert!(diff.contains("minecraft:chests/simple_dungeon"));
        assert!(diff.contains("custom_mod:add_emerald"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn m3c_missing_dependency_blocks_loot_tags_recipes_and_hooks() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        fresh_suite();
        let dir = lmb_temp_dir("m3c-missing-dep");
        std::fs::write(
            dir.join("custom-mod-1.jar"),
            lmb_loot_glm_jar(r#","depends":{"missing_lib":">=1.0"}"#),
        )
        .unwrap();
        let mut suite = LiveModSuite::new();
        suite.scan_mods_dir(&dir);
        assert!(!suite.admitted_jars.contains("custom-mod-1.jar"));
        assert!(!suite
            .loot_tables_raw
            .contains_key("minecraft:chests/simple_dungeon"));
        assert!(suite.glm_engine.active_order().is_empty());
        assert!(suite.damage_hooks.is_empty());
        assert!(!suite
            .unified_tags
            .export_flat(TagDomain::Item)
            .contains_key("custom_mod:m3c_blocked"));
        assert!(!suite.dependency_resolution.missing_required.is_empty());
        assert!(suite.reports.iter().any(|report| {
            report.file_name == "custom-mod-1.jar"
                && report.diagnostic.contains("dependency admission")
        }));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn m3c_kinetic_frames_chunk_and_stay_dimension_scoped() {
        let mut tags = Vec::new();
        for index in 0..4_097i32 {
            tags.push(create_adapter::factory::KineticUpdateTag {
                pos: FactoryPos::new(0, index, 64, 0),
                speed_rpm: 16.0,
                stress_capacity: 1.0,
                stress_load: 0.5,
                overstressed: false,
            });
        }
        tags.push(create_adapter::factory::KineticUpdateTag {
            pos: FactoryPos::new(1, 0, 64, 0),
            speed_rpm: 16.0,
            stress_capacity: 1.0,
            stress_load: 0.5,
            overstressed: false,
        });
        let frames = create_adapter::neoforge_wire::encode_kinetic_batches(&tags, 99);
        let chunks: Vec<_> = frames
            .iter()
            .map(|frame| {
                create_adapter::neoforge_wire::decode_kinetic_batch_chunk(frame)
                    .expect("valid kinetic chunk")
            })
            .collect();
        assert!(chunks.iter().all(|chunk| chunk.tags.len() <= 4096));
        assert_eq!(
            chunks
                .iter()
                .filter(|chunk| chunk.dimension_id == 0)
                .map(|chunk| chunk.tags.len())
                .sum::<usize>(),
            4097
        );
        assert_eq!(
            chunks
                .iter()
                .filter(|chunk| chunk.dimension_id == 1)
                .map(|chunk| chunk.tags.len())
                .sum::<usize>(),
            1
        );
        assert!(chunks
            .iter()
            .filter(|chunk| chunk.dimension_id == 0)
            .all(|chunk| chunk.chunk_total == 2));
    }

    /// A fresh client/server `TcpStream` pair: `send` is the end the server
    /// writes to, `peer` reads exactly those bytes.
    pub(crate) fn lmb_socket_pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let send = TcpStream::connect(addr).unwrap();
        let (peer, _) = listener.accept().unwrap();
        (send, peer)
    }

    // ---------- loopback client fixture (same shape as play_protocol's) ----------

    pub(crate) fn lmb_client(name: &str, eid: i32) -> (Arc<Client>, std::net::TcpStream) {
        let (stream, peer) = lmb_socket_pair();
        let me = Arc::new(Client {
            eid,
            uuid: [0x77u8; 16],
            name: name.to_string(),
            pos: Mutex::new((0.5, 65.0, 0.5, 0.0, 0.0, true)),
            teleport: Mutex::new(Default::default()),
            hp: Mutex::new(20.0),
            sock: Mutex::new(stream),
            inv: Mutex::new(HashMap::new()),
            cursor: Mutex::new((0, 0, Vec::new())),
            drag: Mutex::new((0, Vec::new())),
            open_chest: Mutex::new(None),
            chest_sync: Mutex::new(None),
            open_furnace: Mutex::new(None),
            craft: Mutex::new(HashMap::new()),
            craft9: Mutex::new(HashMap::new()),
            open_table: Mutex::new(false),
            bow_draw: Mutex::new(None),
            dig: Mutex::new(None),
            eat_start: Mutex::new(None),
            blocking: Mutex::new(false),
            sprinting: Mutex::new(false),
            sneaking: Mutex::new(false),
            last_melee: Mutex::new(Instant::now() - Duration::from_secs(10)),
            fall_fly: Mutex::new(false),
            invulnerable: Mutex::new(0),
            spawn_invulnerable: AtomicI32::new(0),
            last_hurt: Mutex::new(0.0),
            shield_cd: Mutex::new(Instant::now() - Duration::from_secs(10)),
            absorb: Mutex::new(0.0),
            pearl_cd: Mutex::new(Instant::now() - Duration::from_secs(10)),
            xp: Mutex::new(0),
            skin: Mutex::new(None),
            seen: Mutex::new(EntityIntSet::default()),
            chunks: Mutex::new(HashSet::new()),
            chunk_ack: Mutex::new(ChunkFeedback::new(1)),
            gen_sources: Mutex::new(GenSources::default()),
            gm: Mutex::new(0),
            fall_from: Mutex::new(65.0),
            food: Mutex::new(20),
            air: Mutex::new(server_ticks(AIR_SUPPLY_GT) as i32),
            armor_pts: Mutex::new(0),
            sat: Mutex::new(5.0),
            walk_acc: Mutex::new(0.0),
            lastp: Mutex::new((0.5, 65.0, 0.5)),
            spawn_pt: Mutex::new(None),
            dim: Mutex::new(DimId::Overworld),
            spawn_dim: Mutex::new(DimId::Overworld),
            view: Mutex::new(2),
            in_portal: Mutex::new(false),
            portal_at: Mutex::new(None),
            held: Mutex::new(0),
            effs: Mutex::new(Vec::new()),
            lod_v1_enabled: AtomicBool::new(false),
            underground_revealed: AtomicBool::new(false),
            sleeping: Mutex::new(None),
            inv_state_id: AtomicI32::new(0),
            generic_kill_pending: AtomicBool::new(false),
            use_on_resend: Mutex::new(None),
            chunk_warm: Mutex::new(HashMap::new()),
        });
        (me, peer)
    }

    /// Read one framed server packet from the client peer. TCP may coalesce
    /// or split frames, so `stash` buffers bytes across calls: only the
    /// varint-delimited frame is consumed per call.
    pub(super) fn lmb_read_frame(
        peer: &mut TcpStream,
        stash: &mut Vec<u8>,
    ) -> Option<(i64, Vec<u8>)> {
        peer.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        loop {
            {
                let mut sl = stash.as_slice();
                if let Some(len) = read_varint(&mut sl) {
                    let head = stash.len() - sl.len();
                    if sl.len() >= len as usize {
                        let mut frame = &sl[..len as usize];
                        let id = read_varint(&mut frame)?;
                        let body = frame.to_vec();
                        stash.drain(..head + len as usize);
                        return Some((id, body));
                    }
                }
            }
            let mut buf = [0u8; 4096];
            let n = peer.read(&mut buf).ok()?;
            if n == 0 {
                return None;
            }
            stash.extend_from_slice(&buf[..n]);
        }
    }

    /// Decode a `custom_payload` S2C body into `(channel, payload)`.
    pub(super) fn lmb_decode_payload(body: &[u8]) -> (String, Vec<u8>) {
        let mut sl = body;
        let len = read_varint(&mut sl).expect("channel varint") as usize;
        let (channel, payload) = sl.split_at(len);
        (
            std::str::from_utf8(channel).unwrap().to_string(),
            payload.to_vec(),
        )
    }

    pub(crate) fn lmb_silent(peer: &mut TcpStream) -> bool {
        peer.set_read_timeout(Some(Duration::from_millis(150))).ok();
        let silent = peer.read(&mut [0u8; 8]).is_err();
        peer.set_read_timeout(Some(Duration::from_secs(5))).ok();
        silent
    }

    // ---------- boot scan ----------

    #[test]
    fn live_mod_bridge_auto_registers_native_bundles_on_boot() {
        let _guard = crate::world_guard();
        let dir = lmb_temp_dir("bundle-boot");
        let adapted = dir.join("adapted");
        std::fs::create_dir_all(&adapted).unwrap();
        for (path, id, channel) in [
            (dir.join("first.bundle.json"), "first:mod", "first:sync"),
            (
                adapted.join("second.bundle.json"),
                "second:mod",
                "second:sync",
            ),
        ] {
            std::fs::write(path, format!(
                r#"{{"schema":"megu-mod-bundle/1","mod_id":"{id}","mc_version_range":"[1.21.1,1.21.1]","portals":[],"progression_barriers":[],"biome_regions":[],"creatures":[],"custom_channels":["{channel}"]}}"#
            )).unwrap();
        }
        // A parsed but incompatible bundle must not reserve the id of a
        // subsequent valid bundle during the same boot.
        std::fs::write(dir.join("a-incompatible.bundle.json"),
            r#"{"schema":"megu-mod-bundle/1","mod_id":"first:mod","mc_version_range":"[1.20.1,1.20.1]","portals":[],"progression_barriers":[],"biome_regions":[],"creatures":[],"custom_channels":[]}"#
        ).unwrap();
        std::fs::write(dir.join("invalid.bundle.json"), r#"{"schema":"wrong"}"#).unwrap();
        let previous = std::env::var_os("MEGU_MODS_DIR");
        std::env::set_var("MEGU_MODS_DIR", &dir);
        live_mod_suite_boot();
        if let Some(value) = previous {
            std::env::set_var("MEGU_MODS_DIR", value);
        } else {
            std::env::remove_var("MEGU_MODS_DIR");
        }
        let runtime = live_mod_unified_runtime();
        assert_eq!(runtime.installed_mod_ids(), &["first:mod", "second:mod"]);
        assert!(runtime.is_channel_registered("first:sync"));
        assert!(runtime.is_channel_registered("second:sync"));
        fresh_suite();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn live_mod_bridge_auto_adapts_jars_on_boot() {
        let _guard = crate::world_guard();
        let dir = lmb_temp_dir("jar-boot");
        std::fs::write(
            dir.join("sodium-0.6.jar"),
            lmb_test_jar(&[("fabric.mod.json", &lmb_fabric_manifest("sodium"))]),
        )
        .unwrap();
        std::fs::write(
            dir.join("delightaddon-1.jar"),
            lmb_culinary_jar("delightaddon"),
        )
        .unwrap();
        std::fs::write(
            dir.join("safemod-1.jar"),
            lmb_inject_jar(
                "com/safemod",
                "net/minecraft/world/entity/LivingEntity",
                "hurt",
            ),
        )
        .unwrap();
        std::fs::write(
            dir.join("redirectmod-1.jar"),
            lmb_redirect_jar(
                "com/redirectmod",
                "net/minecraft/world/entity/LivingEntity",
                "hurt",
            ),
        )
        .unwrap();
        let previous = std::env::var_os("MEGU_MODS_DIR");
        std::env::set_var("MEGU_MODS_DIR", &dir);
        live_mod_suite_boot();
        if let Some(value) = previous {
            std::env::set_var("MEGU_MODS_DIR", value);
        } else {
            std::env::remove_var("MEGU_MODS_DIR");
        }
        let (adapted, cooking_recipes, hooks, reports) = {
            let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
            (
                suite.auto_adapted.clone(),
                suite.culinary_stats.cooking_recipes,
                suite.lifted_hooks.clone(),
                suite.reports.clone(),
            )
        };
        fresh_suite();
        std::fs::remove_dir_all(dir).unwrap();

        // The active list excludes both skipped and Tier 3 JARs; they still
        // have report rows. Only the verified Tier 2 JAR installs a hook.
        assert_eq!(adapted.len(), 2);
        assert_eq!(cooking_recipes, 1);
        assert_eq!(
            adapted
                .iter()
                .find(|m| m.mod_id == "delightaddon")
                .unwrap()
                .tag_files,
            1
        );
        let safe = adapted.iter().find(|m| m.mod_id == "safemod").unwrap();
        assert_eq!(safe.tier, AdaptationTier::Tier2LiftedShim);
        assert_eq!(safe.lifted_hooks.len(), 1);
        assert_eq!(hooks.len(), 1);
        assert_eq!(hooks[0].1.hook, StandardEventHook::EntityDamagePre);
        assert!(!adapted.iter().any(|m| m.mod_id == "redirectmod"));
        let fallback = reports.iter().find(|r| r.mod_id == "redirectmod").unwrap();
        assert_eq!(fallback.tier, AdaptationTier::Tier3FallbackRequired);
        assert!(reports.iter().any(|r| {
            r.mod_id == "sodium"
                && r.tier == AdaptationTier::AutoSkipped
                && r.diagnostic.contains(REASON_SUPERSEDED)
        }));
    }

    #[test]
    fn wire_mods_boot_scan_supersedes_loads_culinary_and_classifies() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        fresh_suite();
        let dir = lmb_temp_dir("scan");
        std::fs::write(
            dir.join("sodium-0.6.13.jar"),
            lmb_test_jar(&[("fabric.mod.json", &lmb_fabric_manifest("sodium"))]),
        )
        .unwrap();
        std::fs::write(
            dir.join("farmersdelight-1.2.jar"),
            lmb_culinary_jar("farmersdelight"),
        )
        .unwrap();
        std::fs::write(
            dir.join("delightaddon-9.jar"),
            lmb_culinary_jar("delightaddon"),
        )
        .unwrap();
        std::fs::write(
            dir.join("safemod-1.0.jar"),
            lmb_inject_jar(
                "com/safemod",
                "net/minecraft/world/entity/LivingEntity",
                "hurt",
            ),
        )
        .unwrap();
        std::fs::write(
            dir.join("redirectmod-2.0.jar"),
            lmb_redirect_jar(
                "com/redirectmod",
                "net/minecraft/world/entity/LivingEntity",
                "hurt",
            ),
        )
        .unwrap();

        let mut suite = LiveModSuite::new();
        suite.scan_mods_dir(&dir);

        // Superseded perf mod: classified before any bytecode work.
        let sodium = suite
            .reports
            .iter()
            .find(|r| r.mod_id == "sodium")
            .expect("sodium report");
        assert_eq!(sodium.tier, AdaptationTier::AutoSkipped);
        assert!(
            sodium.diagnostic.contains(REASON_SUPERSEDED),
            "{}",
            sodium.diagnostic
        );
        assert_eq!(
            sodium.classes_scanned, 0,
            "superseded jars are never scanned"
        );

        // Culinary jars merged base + addon content into the live registry.
        let stats = &suite.culinary_stats;
        assert_eq!(stats.cooking_recipes, 2, "{stats:?}");
        assert_eq!(stats.cutting_recipes, 2, "{stats:?}");
        assert_eq!(stats.loot_modifiers, 2, "{stats:?}");
        assert_eq!(stats.food_specs, 2, "{stats:?}");
        assert!(stats.tag_values >= 4, "{stats:?}");
        assert!(suite
            .culinary
            .food_spec("farmersdelight:test_soup")
            .is_some());
        assert!(suite.culinary.food_spec("delightaddon:test_soup").is_some());

        // The safe @Inject jar promotes to the lifted Tier 2 shim.
        let safe = suite
            .reports
            .iter()
            .find(|r| r.mod_id == "safemod")
            .expect("safemod report");
        assert_eq!(
            safe.tier,
            AdaptationTier::Tier2LiftedShim,
            "{}",
            safe.diagnostic
        );
        assert_eq!(safe.mixin_sites, 1);

        // The @Redirect jar stays Tier 3 with a mixin diagnostic.
        let redirect = suite
            .reports
            .iter()
            .find(|r| r.mod_id == "redirectmod")
            .expect("redirectmod report");
        assert_eq!(redirect.tier, AdaptationTier::Tier3FallbackRequired);
        assert!(
            redirect.diagnostic.to_uppercase().contains("MIXIN"),
            "{}",
            redirect.diagnostic
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wire_mods_classify_data_only_and_unverified_bytecode() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let options = AutoAdaptOptions {
            target: LIVE_MOD_MC_TARGET,
            ..AutoAdaptOptions::default()
        };
        // No `.class` members at all -> pure data jar -> native bundle.
        let data_jar = lmb_test_jar(&[("data/x/recipes/a.json", br#"{"type":"x:y"}"#)]);
        let result = auto_adapt_jar_bytes(&data_jar, "datamod.jar", &options).unwrap();
        assert_eq!(result.tier, AdaptationTier::NativeBundle);
        assert_eq!(result.data.java_class_members, 0);
        assert_eq!(
            result.bundle.as_ref().map(|b| b.mod_id.as_str()),
            Some("datamod"),
            "the synthesized bundle carries the filename-inferred mod id"
        );

        // Bytecode present but no mixin sites -> fail-closed Tier 3. The
        // manifest keeps the loader-metadata blocker out so the exact
        // bytecode blocker is what lands.
        let cls = build_class("com/codemod/Thing", vec![], vec![]);
        let manifest = lmb_fabric_manifest("codemod");
        let code_jar = lmb_test_jar(&[
            ("fabric.mod.json", manifest.as_slice()),
            ("com/codemod/Thing.class", cls.as_slice()),
        ]);
        let result = auto_adapt_jar_bytes(&code_jar, "codemod.jar", &options).unwrap();
        assert_eq!(result.tier, AdaptationTier::Tier3FallbackRequired);
        assert!(result
            .mixin_scan
            .as_ref()
            .is_some_and(|scan| scan.sites.is_empty()));
        assert!(
            result
                .blockers
                .iter()
                .any(|b| b.contains("no liftable mixin sites")),
            "{:?}",
            result.blockers
        );

        // A truncated jar fails closed: the adaptation pass reports Err
        // rather than guessing at a mod it cannot read.
        assert!(auto_adapt_jar_bytes(&[0x50, 0x4b, 1, 2], "badmod.jar", &options).is_err());
    }

    // ---------- auto-adapter unified path ----------

    #[test]
    fn live_mod_bridge_renamed_superseded_mod_auto_skips() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        fresh_suite();
        let dir = lmb_temp_dir("renamed-superseded");
        // The filename infers "harmless-tweaks" — only the manifest-declared
        // id reveals the superseded perf mod; `auto_adapt_mods_dir` still
        // skips it before a single `.class` byte is read.
        let manifest = br#"{"schemaVersion":1,"id":"lithium","version":"9.9.9","environment":"*"}"#;
        std::fs::write(
            dir.join("harmless-tweaks-1.0.jar"),
            lmb_test_jar(&[("fabric.mod.json", manifest)]),
        )
        .unwrap();
        // A superseded-looking filename cannot stand in for loader metadata.
        std::fs::write(dir.join("sodium-0.6.jar"), lmb_test_jar(&[("x.bin", b"x")])).unwrap();
        let mut suite = LiveModSuite::new();
        suite.scan_mods_dir(&dir);
        let report = suite
            .reports
            .iter()
            .find(|r| r.mod_id == "lithium")
            .expect("lithium report");
        assert_eq!(report.tier, AdaptationTier::AutoSkipped);
        assert_eq!(
            report.classes_scanned, 0,
            "superseded jars are never scanned"
        );
        assert!(
            report.diagnostic.contains(REASON_SUPERSEDED),
            "{}",
            report.diagnostic
        );
        let rejected = suite
            .reports
            .iter()
            .find(|r| r.file_name == "sodium-0.6.jar")
            .expect("manifest-less report");
        assert!(rejected.diagnostic.contains("dependency admission rejected"));
        // Neither the skipped nor the rejected JAR onboards anything.
        assert!(suite.admitted_jars.is_empty());
        assert!(suite.auto_adapted.is_empty());
        assert!(suite.lifted_hooks.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_mod_bridge_synthesized_and_standalone_bundles_live_after_boot() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        fresh_suite();
        let dir = lmb_temp_dir("synth-register");
        // A standalone bundle carrying a progression gate + channel, next
        // to a native data jar the adapter synthesizes a bundle for.
        std::fs::write(
            dir.join("farmersdelight-1.0.jar"),
            lmb_culinary_jar("farmersdelight"),
        )
        .unwrap();
        std::fs::write(
            dir.join("gated.bundle.json"),
            r#"{"schema":"megu-mod-bundle/1","mod_id":"gated_pack","mc_version_range":"[1.21,)","portals":[],"progression_barriers":[{"id":"gated_pack:seal","dimension":"minecraft:overworld","target_biomes":["minecraft:plains"],"required_advancements":["minecraft:story/mine_diamond"],"block_break_protected":true,"block_place_protected":false,"enforce_effects":[],"periodic_damage":null}],"biome_regions":[],"creatures":[],"custom_channels":["gated_pack:sync"]}"#,
        )
        .unwrap();
        let mut suite = LiveModSuite::new();
        suite.scan_mods_dir(&dir);

        // Standalone files register first; the adapter's synthesized
        // `megu-mod-bundle/1` for the native jar joins the same
        // runtime — one registry, zero manual steps.
        assert_eq!(
            suite.unified.installed_mod_ids(),
            &["gated_pack", "farmersdelight"]
        );
        assert!(suite.unified.is_channel_registered("gated_pack:sync"));
        // The standalone bundle's rules already gate in the barrier engine
        // the boot scan refreshed.
        assert!(matches!(
            suite.barriers.check_progression(
                "minecraft:overworld",
                "minecraft:plains",
                &BTreeSet::new(),
                false,
            ),
            ProgressionVerdict::Locked { .. }
        ));
        // And the native jar's discovered culinary content is live too.
        assert!(suite
            .culinary
            .food_spec("farmersdelight:test_soup")
            .is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_mod_bridge_dispatch_hook_answers_lifted_bindings_after_boot() {
        let _guard = crate::world_guard();
        fresh_suite();
        let dir = lmb_temp_dir("dispatch");
        std::fs::write(
            dir.join("safemod-1.0.jar"),
            lmb_inject_jar(
                "com/safemod",
                "net/minecraft/world/entity/LivingEntity",
                "hurt",
            ),
        )
        .unwrap();
        let previous = std::env::var_os("MEGU_MODS_DIR");
        std::env::set_var("MEGU_MODS_DIR", &dir);
        live_mod_suite_boot();
        if let Some(value) = previous {
            std::env::set_var("MEGU_MODS_DIR", value);
        } else {
            std::env::remove_var("MEGU_MODS_DIR");
        }

        // The lifted JAR's binding fires EntityDamagePre — live-queryable
        // the instant boot returns.
        let fired = live_mod_dispatch_hook(StandardEventHook::EntityDamagePre);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].0, "safemod");
        assert_eq!(fired[0].1.site.mixin_class, "com/safemod/mixin/TestMixin");
        assert!(fired[0].1.cancellable);
        assert!(live_mod_dispatch_hook(StandardEventHook::BlockBreakPre).is_empty());

        // An inactive suite dispatches nothing.
        fresh_suite();
        assert!(live_mod_dispatch_hook(StandardEventHook::EntityDamagePre).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------- appleskin wire ----------

    #[test]
    fn wire_mods_appleskin_emits_767_custom_payload_with_delta_suppression() {
        let _guard = crate::world_guard();
        fresh_suite();
        live_mod_suite()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active = true;
        live_mod_refresh_hook_gate();
        let (me, mut peer) = lmb_client("wire_appleskin", 977_101);

        // First observation emits both channels once each on the verified
        // play-phase 0x19 id, each a bare 4B BE f32.
        let mut stash = Vec::new();
        live_mod_appleskin_sync(&me);
        let mut channels = Vec::new();
        for _ in 0..2 {
            let (id, body) = lmb_read_frame(&mut peer, &mut stash).expect("appleskin frame");
            assert_eq!(id, LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID);
            let (channel, payload) = lmb_decode_payload(&body);
            assert_eq!(payload.len(), 4, "AppleSkin payload is one BE f32");
            channels.push((channel, payload));
        }
        channels.sort();
        assert_eq!(channels[0].0, CHANNEL_APPLESKIN_EXHAUSTION);
        assert_eq!(channels[1].0, CHANNEL_APPLESKIN_SATURATION);
        let sat_sent = f32::from_be_bytes(channels[1].1.clone().try_into().unwrap());
        assert_eq!(sat_sent, 5.0);

        // Sub-epsilon drift is suppressed; a >=0.01 move emits once.
        *me.sat.lock().unwrap_or_else(|e| e.into_inner()) = 5.005;
        live_mod_appleskin_sync(&me);
        assert!(lmb_silent(&mut peer), "sub-epsilon drift must stay silent");

        // Advance one server tick so the DistanceTier::Near coalescer's
        // 1-tick cadence allows the next changed observation to emit.
        TICK_IDX.fetch_add(1, Ordering::Relaxed);
        *me.sat.lock().unwrap_or_else(|e| e.into_inner()) = 4.5;
        *me.walk_acc.lock().unwrap_or_else(|e| e.into_inner()) = 0.25;
        live_mod_appleskin_sync(&me);
        let mut channels = Vec::new();
        for _ in 0..2 {
            let (id, body) = lmb_read_frame(&mut peer, &mut stash).expect("appleskin frame");
            assert_eq!(id, 0x19);
            channels.push(lmb_decode_payload(&body));
        }
        channels.sort();
        assert_eq!(channels[0].0, CHANNEL_APPLESKIN_EXHAUSTION);
        assert_eq!(
            f32::from_be_bytes(channels[0].1.clone().try_into().unwrap()),
            0.25
        );
        assert_eq!(channels[0].1.len(), 4);
        assert_eq!(channels[1].0, CHANNEL_APPLESKIN_SATURATION);
        assert_eq!(
            f32::from_be_bytes(channels[1].1.clone().try_into().unwrap()),
            4.5
        );

        // An inactive suite emits nothing even with changed values.
        fresh_suite();
        let (me2, mut peer2) = lmb_client("wire_appleskin_off", 977_102);
        *me2.sat.lock().unwrap_or_else(|e| e.into_inner()) = 1.0;
        live_mod_appleskin_sync(&me2);
        assert!(lmb_silent(&mut peer2), "inactive suite must emit nothing");
    }

    #[test]
    fn live_mod_bridge_season_sync_is_ssn1_and_suppressed_per_player() {
        let _guard = crate::world_guard();
        use mod_adapter_core::season_primitives::{decode_ssn1, SSN1_FRAME_LEN, SSN1_MAGIC};

        fresh_suite();
        live_mod_suite()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active = true;
        let (player_a, mut peer_a) = lmb_client("wire_season_a", 977_201);
        let (player_b, mut peer_b) = lmb_client("wire_season_b", 977_202);
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend([Arc::clone(&player_a), Arc::clone(&player_b)]);

        let (channel, payload) = live_mod_season_sync_frame(0, 0.8).unwrap();
        assert_eq!(channel, "megu:season");
        assert_eq!(payload.len(), SSN1_FRAME_LEN);
        assert_eq!(&payload[..4], SSN1_MAGIC);
        assert!(decode_ssn1(&payload).is_some());
        assert!(live_mod_emit_season_sync(977_201, 0, 0.8));
        let mut stash_a = Vec::new();
        let (id, body) = lmb_read_frame(&mut peer_a, &mut stash_a).unwrap();
        assert_eq!(id, LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID);
        assert_eq!(lmb_decode_payload(&body), (channel, payload.clone()));
        assert!(!live_mod_emit_season_sync(977_201, 0, 0.8));
        assert!(lmb_silent(&mut peer_a));

        assert!(live_mod_emit_season_sync(977_202, 0, 0.8));
        let (id, body) = lmb_read_frame(&mut peer_b, &mut Vec::new()).unwrap();
        assert_eq!(id, LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID);
        assert_eq!(
            lmb_decode_payload(&body),
            ("megu:season".into(), payload.clone())
        );
        assert!(live_mod_emit_season_sync(977_201, 24_000 * 8, 0.8));
        let (_, body) = lmb_read_frame(&mut peer_a, &mut stash_a).unwrap();
        let (_, changed) = lmb_decode_payload(&body);
        assert!(decode_ssn1(&changed).is_some());
        assert_ne!(changed, payload);

        assert!(!live_mod_emit_season_sync(u64::MAX, 0, 0.8));
        assert!(live_mod_season_sync_frame(0, f32::NAN).is_none());
        clients()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|client| client.eid != 977_201 && client.eid != 977_202);
        fresh_suite();
    }

    #[test]
    fn live_mod_bridge_holiday_and_harvest_adapters() {
        assert_eq!(
            live_mod_roll_halloween_headgear("minecraft:zombie", 10, 31, 0.01),
            Some(("minecraft:jack_o_lantern", 0.0))
        );
        assert_eq!(
            live_mod_roll_halloween_headgear("minecraft:skeleton", 10, 31, 0.1),
            Some(("minecraft:carved_pumpkin", 0.0))
        );
        assert_eq!(
            live_mod_roll_halloween_headgear("minecraft:creeper", 10, 31, 0.01),
            None
        );
        assert_eq!(
            live_mod_roll_halloween_headgear("minecraft:zombie", 10, 30, 0.01),
            None
        );
        assert_eq!(
            live_mod_roll_halloween_headgear("minecraft:zombie", 13, 31, 0.01),
            None
        );
        assert_eq!(
            live_mod_chest_holiday_variant("minecraft:chest", 12, 25),
            "christmas_present"
        );
        assert_eq!(
            live_mod_chest_holiday_variant("minecraft:trapped_chest", 12, 24),
            "christmas_present"
        );
        assert_eq!(
            live_mod_chest_holiday_variant("minecraft:ender_chest", 12, 25),
            "standard"
        );
        assert_eq!(
            live_mod_chest_holiday_variant("minecraft:chest", 12, 27),
            "standard"
        );
        assert_eq!(
            live_mod_try_qol_right_click_harvest(
                true,
                "minecraft:wheat",
                7,
                7,
                "minecraft:wheat",
                "minecraft:wheat_seeds",
                3,
                2
            ),
            Some((0, 3, 1))
        );
        assert_eq!(
            live_mod_try_qol_right_click_harvest(
                true,
                "minecraft:carrots",
                7,
                7,
                "minecraft:carrot",
                "minecraft:carrot",
                3,
                0
            ),
            Some((0, 2, 0))
        );
        assert!(live_mod_try_qol_right_click_harvest(
            true,
            "minecraft:wheat",
            7,
            7,
            "minecraft:wheat",
            "minecraft:wheat_seeds",
            3,
            0
        )
        .is_none());
        assert!(live_mod_try_qol_right_click_harvest(
            false,
            "minecraft:wheat",
            7,
            7,
            "minecraft:wheat",
            "minecraft:wheat_seeds",
            3,
            2
        )
        .is_none());
    }

    // ---------- progression barrier ----------

    fn lmb_gate_rule() -> ProgressionRule {
        ProgressionRule {
            id: "gate:test".to_string(),
            dimension: "minecraft:overworld".to_string(),
            target_biomes: BTreeSet::from([
                "minecraft:plains".to_string(),
                String::new(), // ungenerated worlds resolve to "" — opt-in sealed
            ]),
            required_advancements: vec!["minecraft:story/mine_diamond".to_string()],
            block_break_protected: true,
            block_place_protected: true,
            enforce_effects: vec![("minecraft:darkness".to_string(), 200, 0)],
            periodic_damage: Some((1.0, 40)),
        }
    }

    #[test]
    fn wire_mods_progression_barrier_locks_and_allows() {
        let _guard = crate::world_guard();
        fresh_suite();
        live_mod_suite()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .barriers = ProgressionBarrierEngine::new(vec![lmb_gate_rule()]);

        // Missing the gate advancement -> Locked with the full payload.
        let verdict = live_check_progression_barrier(
            "minecraft:overworld",
            "minecraft:plains",
            &BTreeSet::new(),
            false,
        );
        let LiveProgressionVerdict::Locked {
            rule_id,
            missing_advancements,
            block_break_blocked,
            periodic_damage,
            ..
        } = verdict
        else {
            panic!("expected locked verdict, got {verdict:?}");
        };
        assert_eq!(rule_id, "gate:test");
        assert_eq!(missing_advancements, ["minecraft:story/mine_diamond"]);
        assert!(block_break_blocked);
        assert_eq!(periodic_damage, Some((1.0, 40)));

        // Holding it -> Allowed; creative bypasses regardless.
        let held = BTreeSet::from(["minecraft:story/mine_diamond".to_string()]);
        assert_eq!(
            live_check_progression_barrier("minecraft:overworld", "minecraft:plains", &held, false),
            LiveProgressionVerdict::Allowed
        );
        assert_eq!(
            live_check_progression_barrier(
                "minecraft:overworld",
                "minecraft:plains",
                &BTreeSet::new(),
                true
            ),
            LiveProgressionVerdict::Allowed
        );
        // Another dimension/biome never matches this rule.
        assert_eq!(
            live_check_progression_barrier(
                "minecraft:the_nether",
                "minecraft:plains",
                &BTreeSet::new(),
                false
            ),
            LiveProgressionVerdict::Allowed
        );
        assert_eq!(
            live_check_progression_barrier(
                "minecraft:overworld",
                "minecraft:desert",
                &BTreeSet::new(),
                false
            ),
            LiveProgressionVerdict::Allowed
        );
        fresh_suite();
    }

    #[test]
    fn wire_mods_progression_denies_break_and_resyncs() {
        let _guard = crate::world_guard();
        fresh_suite();
        {
            let mut suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
            suite.barriers = ProgressionBarrierEngine::new(vec![lmb_gate_rule()]);
        }
        let (me, mut peer) = lmb_client("wire_gate", 977_103);

        // The gate's `""` biome entry matches the ungenerated test world, so
        // the dig is denied and the cell resynced (0x09 block update).
        assert!(live_progression_denies_break(
            &me,
            DimId::Overworld,
            4,
            64,
            4
        ));
        let mut stash = Vec::new();
        let (id, _) = lmb_read_frame(&mut peer, &mut stash).expect("resync frame");
        assert_eq!(id, 0x09, "denied dig resyncs the client block view");

        // Granting the required advancement (outside the vanilla tree, via
        // the bridge-side grant path) opens the gate.
        assert!(live_progression_grant(
            &me.name,
            "minecraft:story/mine_diamond"
        ));
        assert!(!live_progression_denies_break(
            &me,
            DimId::Overworld,
            4,
            64,
            4
        ));

        // Empty rules short-circuit before any world lookup.
        fresh_suite();
        assert!(!live_progression_denies_break(
            &me,
            DimId::Overworld,
            4,
            64,
            4
        ));
    }

    #[test]
    fn wire_mods_progression_json_parses_rules() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let json = br#"{"rules":[{
            "id":"gate:a","dimension":"twilightforest:twilight_forest",
            "biomes":["twilightforest:naga_courtyard"],
            "requires":["twilightforest:progress/naga"],
            "block_break":true,"block_place":false,
            "effects":[["minecraft:darkness",200,0]],
            "damage":[1.5,40]}]}"#;
        let rules = live_mod_progression_rules_from_json(json).unwrap();
        assert_eq!(rules.len(), 1);
        let rule = &rules[0];
        assert_eq!(rule.id, "gate:a");
        assert_eq!(rule.dimension, "twilightforest:twilight_forest");
        assert!(rule.target_biomes.contains("twilightforest:naga_courtyard"));
        assert_eq!(rule.required_advancements, ["twilightforest:progress/naga"]);
        assert!(rule.block_break_protected);
        assert!(!rule.block_place_protected);
        assert_eq!(
            rule.enforce_effects,
            [("minecraft:darkness".to_string(), 200, 0)]
        );
        assert_eq!(rule.periodic_damage, Some((1.5, 40)));
        assert!(live_mod_progression_rules_from_json(b"not json").is_err());
        assert!(live_mod_progression_rules_from_json(br#"{"rules":[]}"#)
            .unwrap()
            .is_empty());
    }

    // ---------- mod sync manifest ----------

    #[test]
    fn wire_mods_msy1_manifest_served_on_join() {
        let _guard = crate::world_guard();
        fresh_suite();
        let dir = lmb_temp_dir("sync");
        let manifest_path = dir.join("manifest.json");
        let sha = "a".repeat(64);
        let json = format!(
            r#"{{"entries":[{{"mod_id":"jei","file_name":"jei.jar",
                "download_url":"https://cdn.modrinth.com/data/jei/jei.jar",
                "sha256_hex":"{sha}","size_bytes":12345}}]}}"#
        );
        std::fs::write(&manifest_path, json).unwrap();
        {
            let mut suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
            suite.arm_mod_sync_json(&manifest_path);
            assert!(suite.mod_sync_body.is_some(), "valid manifest must arm");
        }

        // The join hook emits one 0x19 frame on `megu:mod_sync_v1`
        // whose body decodes as MSY1 back into the same entry.
        let (mut send, mut peer) = lmb_socket_pair();
        live_mod_sync_on_join(&mut send);
        let mut stash = Vec::new();
        let (id, body) = lmb_read_frame(&mut peer, &mut stash).expect("msy1 frame");
        assert_eq!(id, LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID);
        let (channel, msy1) = lmb_decode_payload(&body);
        assert_eq!(channel, lmb_sync::MOD_SYNC_CHANNEL);
        assert!(msy1.starts_with(&lmb_sync::MSY1_MAGIC));
        let decoded = lmb_sync::decode_sync_manifest(&msy1).unwrap();
        assert_eq!(decoded.entries.len(), 1);
        assert_eq!(decoded.entries[0].mod_id, "jei");
        assert_eq!(decoded.entries[0].file_name, "jei.jar");
        assert_eq!(decoded.entries[0].size_bytes, 12345);
        assert_eq!(decoded.entries[0].sha256_hex, sha);

        // Nothing armed -> nothing sent.
        fresh_suite();
        let (mut send2, mut peer2) = lmb_socket_pair();
        live_mod_sync_on_join(&mut send2);
        assert!(lmb_silent(&mut peer2), "unarmed manifest must emit nothing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wire_mods_msy1_arm_rejects_bad_manifest() {
        // Touches process-global server state; serialized on the world guard.
        let _guard = crate::world_guard();
        fresh_suite();
        let dir = lmb_temp_dir("syncbad");
        // http:// (not https) on a trusted host still fails the URL check.
        let bad = dir.join("bad.json");
        std::fs::write(
            &bad,
            br#"{"entries":[{"mod_id":"jei","file_name":"jei.jar",
                "download_url":"http://cdn.modrinth.com/x.jar",
                "sha256_hex":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "size_bytes":10}]}"#,
        )
        .unwrap();
        {
            let mut suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
            suite.arm_mod_sync_json(&bad);
            assert!(
                suite.mod_sync_body.is_none(),
                "untrusted scheme must not arm"
            );
        }
        // Malformed JSON arms nothing either.
        let worse = dir.join("worse.json");
        std::fs::write(&worse, b"{").unwrap();
        {
            let mut suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
            suite.arm_mod_sync_json(&worse);
            assert!(suite.mod_sync_body.is_none());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------- protocol pin ----------

    #[test]
    fn wire_mods_protocol_table_pins_767() {
        assert_eq!(megu_core::version::TargetVersion::V1_21_1.protocol(), 767);
        assert_eq!(LIVE_MOD_S2C_CUSTOM_PAYLOAD_ID, 0x19);
    }

    // ---------- mixin lifter sanity through the bridge path ----------

    #[test]
    fn wire_mods_inject_sites_lift_and_redirects_fail_closed() {
        // Touches process-global server state; serialized on the world guard.

        let _guard = crate::world_guard();

        let jar = lmb_inject_jar(
            "com/safemod",
            "net/minecraft/world/entity/LivingEntity",
            "hurt",
        );
        let report = scan_jar_mixins_with_options(&jar, JarScanOptions::default()).unwrap();
        assert_eq!(report.sites.len(), 1);
        assert_eq!(report.sites[0].annotation, MixinAnnotationKind::Inject);
        assert_eq!(report.sites[0].at, Some(InjectPoint::Head));
        let MixinLiftVerdict::FullyLiftable(bindings) = &report.verdict else {
            panic!("inject site must lift, got {:?}", report.verdict);
        };
        assert_eq!(bindings[0].hook, StandardEventHook::EntityDamagePre);

        let jar = lmb_redirect_jar(
            "com/redirectmod",
            "net/minecraft/world/entity/LivingEntity",
            "hurt",
        );
        let report = scan_jar_mixins_with_options(&jar, JarScanOptions::default()).unwrap();
        let MixinLiftVerdict::RequiresFallback { unliftable, .. } = &report.verdict else {
            panic!(
                "redirect site must stay unliftable, got {:?}",
                report.verdict
            );
        };
        assert_eq!(unliftable.len(), 1);
    }

}
