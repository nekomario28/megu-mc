// SPDX-License-Identifier: LGPL-3.0-or-later

#[cfg(feature = "mod-suite")]
fn live_zip_field<const N: usize>(jar: &[u8], offset: usize) -> Option<[u8; N]> {
    jar.get(offset..offset.checked_add(N)?)?.try_into().ok()
}

#[cfg(feature = "mod-suite")]
fn live_zip_directory(jar: &[u8]) -> Result<(usize, usize, usize), &'static str> {
    let u16_at = |p| live_zip_field(jar, p).map(u16::from_le_bytes);
    let u32_at = |p| live_zip_field(jar, p).map(u32::from_le_bytes);
    if jar.len() < 22 {
        return Err("truncated zip footer");
    }
    let eocd = (jar.len().saturating_sub(65_557)..=jar.len() - 22)
        .rev()
        .find(|&p| {
            u32_at(p) == Some(0x0605_4b50)
                && u16_at(p + 20).is_some_and(|len| p + 22 + usize::from(len) == jar.len())
        })
        .ok_or("missing zip central directory")?;
    if u16_at(eocd + 4) != Some(0) || u16_at(eocd + 6) != Some(0) {
        return Err("multi-disk zip unsupported");
    }
    let count = usize::from(u16_at(eocd + 10).ok_or("zip entry count")?);
    if count != usize::from(u16_at(eocd + 8).ok_or("zip disk entry count")?) || count > 65_000 {
        return Err("zip entry count mismatch");
    }
    let directory = usize::try_from(u32_at(eocd + 16).ok_or("zip directory offset")?)
        .map_err(|_| "zip offset overflow")?;
    let directory_len = usize::try_from(u32_at(eocd + 12).ok_or("zip directory size")?)
        .map_err(|_| "zip length overflow")?;
    if directory
        .checked_add(directory_len)
        .is_none_or(|end| end > eocd)
    {
        return Err("zip directory truncated");
    }
    Ok((directory, directory + directory_len, count))
}

#[cfg(feature = "mod-suite")]
struct LiveZipMember<'a> {
    name: &'a [u8],
    flags: u16,
    method: u16,
    crc: u32,
    compressed: usize,
    expanded: usize,
    local: usize,
}

#[cfg(feature = "mod-suite")]
#[derive(Clone, Copy)]
enum LiveZipKind {
    Loot,
    Class,
}

#[cfg(feature = "mod-suite")]
impl LiveZipKind {
    fn error(self, loot: &'static str, class: &'static str) -> &'static str {
        match self {
            Self::Loot => loot,
            Self::Class => class,
        }
    }
}

#[cfg(feature = "mod-suite")]
impl<'a> LiveZipMember<'a> {
    fn read(
        jar: &'a [u8],
        cursor: &mut usize,
        end: usize,
        kind: LiveZipKind,
    ) -> Result<Self, &'static str> {
        let u16_at = |p| live_zip_field(jar, p).map(u16::from_le_bytes);
        let u32_at = |p| live_zip_field(jar, p).map(u32::from_le_bytes);
        let p = *cursor;
        if u32_at(p) != Some(0x0201_4b50) {
            return Err("invalid zip central member");
        }
        let flags = u16_at(p + 8).ok_or("zip flags")?;
        let method = u16_at(p + 10).ok_or("zip method")?;
        let crc = match kind {
            LiveZipKind::Class => u32_at(p + 16).ok_or("zip crc")?,
            LiveZipKind::Loot => 0,
        };
        let compressed = usize::try_from(u32_at(p + 20).ok_or("zip compressed size")?)
            .map_err(|_| "zip compressed length overflow")?;
        let expanded = usize::try_from(u32_at(p + 24).ok_or("zip expanded size")?)
            .map_err(|_| "zip expanded length overflow")?;
        let name_len = usize::from(u16_at(p + 28).ok_or("zip name size")?);
        let extra_len = usize::from(u16_at(p + 30).ok_or("zip extra size")?);
        let comment_len = usize::from(u16_at(p + 32).ok_or("zip comment size")?);
        let local = usize::try_from(u32_at(p + 42).ok_or("zip local offset")?)
            .map_err(|_| "zip local offset overflow")?;
        let name_start = p.checked_add(46).ok_or("zip header overflow")?;
        let name_end = name_start
            .checked_add(name_len)
            .ok_or("zip name overflow")?;
        let name = jar.get(name_start..name_end).ok_or("zip name truncated")?;
        *cursor = name_end
            .checked_add(extra_len)
            .and_then(|p| p.checked_add(comment_len))
            .ok_or("zip member overflow")?;
        if *cursor > end {
            return Err("zip central member truncated");
        }
        Ok(Self {
            name,
            flags,
            method,
            crc,
            compressed,
            expanded,
            local,
        })
    }

    fn check_bounds(
        &self,
        count: usize,
        max_members: usize,
        max_member_bytes: usize,
        kind: LiveZipKind,
    ) -> Result<(), &'static str> {
        if count >= max_members || self.expanded > max_member_bytes {
            return Err(kind.error(
                "loot member count or size bound exceeded",
                "class count or size bound exceeded",
            ));
        }
        if self.flags & 1 != 0 || (self.method != 0 && self.method != 8) {
            return Err(kind.error(
                "encrypted or unsupported compressed loot member",
                "encrypted or unsupported compressed class",
            ));
        }
        Ok(())
    }

    fn decode(
        &self,
        jar: &[u8],
        name: &str,
        max_member_bytes: usize,
        kind: LiveZipKind,
    ) -> Result<Vec<u8>, &'static str> {
        use std::io::Read;

        if name.starts_with('/') || name.split('/').any(|segment| segment == "..") {
            return Err(kind.error("unsafe loot member name", "unsafe class member name"));
        }
        let local = self.local;
        if live_zip_field(jar, local).map(u32::from_le_bytes) != Some(0x0403_4b50) {
            return Err(kind.error("invalid local loot header", "invalid local class header"));
        }
        let u16_at = |p| live_zip_field(jar, p).map(u16::from_le_bytes);
        let start = local
            .checked_add(30)
            .and_then(|p| p.checked_add(usize::from(u16_at(local + 26)?)))
            .and_then(|p| p.checked_add(usize::from(u16_at(local + 28)?)))
            .ok_or(kind.error(
                "loot payload offset overflow",
                "class payload offset overflow",
            ))?;
        let end = start
            .checked_add(self.compressed)
            .ok_or(kind.error("loot payload overflow", "class payload overflow"))?;
        let payload = jar
            .get(start..end)
            .ok_or(kind.error("loot payload truncated", "class payload truncated"))?;
        if self.method == 0 {
            return Ok(payload.to_vec());
        }
        let mut out = Vec::new();
        flate2::read::DeflateDecoder::new(payload)
            .take((max_member_bytes + 1) as u64)
            .read_to_end(&mut out)
            .map_err(|_| {
                kind.error(
                    "invalid loot deflate stream",
                    "invalid class deflate stream",
                )
            })?;
        Ok(out)
    }

    fn account_decoded(
        &self,
        len: usize,
        total: &mut usize,
        max_total: usize,
        kind: LiveZipKind,
    ) -> Result<(), &'static str> {
        *total = total
            .checked_add(len)
            .ok_or(kind.error("loot total size overflow", "class total size overflow"))?;
        if len != self.expanded || *total > max_total {
            return Err(kind.error(
                "loot expanded size mismatch or total bound exceeded",
                "class expanded size mismatch or total bound exceeded",
            ));
        }
        Ok(())
    }
}

#[cfg(feature = "mod-suite")]
fn live_mod_zip_members(
    jar: &[u8],
    include: &dyn Fn(&str) -> bool,
    max_members: usize,
    max_member_bytes: usize,
    max_total_bytes: usize,
) -> Result<Vec<LootDataEntry>, &'static str> {
    let (mut cursor, end, count) = live_zip_directory(jar)?;
    let mut decoded_total = 0;
    let mut entries = Vec::new();
    let kind = LiveZipKind::Loot;
    for _ in 0..count {
        let member = LiveZipMember::read(jar, &mut cursor, end, kind)?;
        let Ok(name) = std::str::from_utf8(member.name) else {
            continue;
        };
        if !include(name) {
            continue;
        }
        member.check_bounds(entries.len(), max_members, max_member_bytes, kind)?;
        let decoded = member.decode(jar, name, max_member_bytes, kind)?;
        member.account_decoded(decoded.len(), &mut decoded_total, max_total_bytes, kind)?;
        entries.push(LootDataEntry::new(name.to_string(), decoded));
    }
    if cursor != end {
        return Err("zip directory size mismatch");
    }
    Ok(entries)
}

#[cfg(feature = "mod-suite")]
impl LiveModSuite {
    fn new() -> Self {
        Self {
            active: false,
            reports: Vec::new(),
            unified: UnifiedModRuntime::default(),
            auto_adapted: Vec::new(),
            lifted_hooks: Vec::new(),
            hook_fires: BTreeMap::new(),
            dual_loader: DualLoaderPlan::default(),
            damage_hooks: Vec::new(),
            culinary: CulinaryRegistry::new(),
            culinary_stats: CulinaryDiscoveryStats::default(),
            cooking_pots: HashMap::new(),
            unified_tags: UnifiedTagIndex::vanilla_1_21_1_baseline(),
            cooking_deadlines: std::collections::BTreeSet::new(),
            pot_cluster: mod_adapter_core::culinary_adapter::CookingPotCluster::new(),
            creatures: Vec::new(),
            accessories: HashMap::new(),
            barriers: ProgressionBarrierEngine::new(Vec::new()),
            extra_advancements: BTreeSet::new(),
            appleskin: HashMap::new(),
            season_sync: HashMap::new(),
            mod_sync_body: None,
            mod_sync_root_hash: None,
            registry_plan: None,
            registry_revision: 0,
            mrs1_cache: None,
            recipe_conflicts: RecipeConflictIndex::new(),
            material_unifier: MaterialUnifier::new(
                mod_adapter_core::recipe_conflict_unify::MaterialUnifyConfig::default(),
            ),
            admitted_jars: BTreeSet::new(),
            admitted_mod_ids: BTreeSet::new(),
            dependency_resolution: MissingDependencyPlan::default(),
            load_order: Vec::new(),
            loot_tables_raw: BTreeMap::new(),
            loot_overlay: ModLootOverlayIndex::new(),
            glm_engine: GlobalLootModifierEngine::new(),
            loot_provenance: ProvenanceDiffLedger::new(),
            previous_loot_provenance: ProvenanceDiffLedger::new(),
            loot_reload_diff: ReloadDiffSummary::default(),
            loot_diagnostics: Vec::new(),
            bytecode_loot_hooks: Vec::new(),
            addon_unsupported_serializers: BTreeSet::new(),
        }
    }

    /// One comparable signature token for an ingredient matcher — the same
    /// value a live lookup computes for its input slot, so registered and
    /// queried signatures meet: exact items are material-unified, tags keep
    /// their `#id` spelling, `AnyOf` reduces to its first alternative.
    fn signature_token(&self, matcher: &IngredientMatcher) -> String {
        match matcher {
            IngredientMatcher::Item(id) => {
                self.material_unifier.unify_item_id(id, &self.unified_tags)
            }
            IngredientMatcher::Tag(tag) => format!("#{tag}"),
            IngredientMatcher::AnyOf(alts) => alts
                .first()
                .map(|m| self.signature_token(m))
                .unwrap_or_default(),
        }
    }

    /// Rebuild the recipe conflict index over the merged culinary registry:
    /// two recipes claiming the same input signature become candidates the
    /// resolver ranks deterministically — exactly the OreDictionary overlap
    /// this surface exists for.
    fn rebuild_recipe_conflicts(&mut self) {
        self.recipe_conflicts = RecipeConflictIndex::new();
        for recipe in &self.culinary.cooking_recipes {
            let tokens: Vec<String> = recipe
                .ingredients
                .iter()
                .map(|matcher| self.signature_token(matcher))
                .collect();
            let signature = InputSignature::shapeless(tokens.iter().map(|token| token.as_str()));
            self.recipe_conflicts.register(
                signature,
                RecipeCandidate {
                    recipe_id: recipe.id.clone(),
                    output_item: recipe.result_item.clone(),
                    output_count: recipe.result_count,
                    mod_namespace: recipe
                        .id
                        .split(':')
                        .next()
                        .unwrap_or("minecraft")
                        .to_string(),
                },
            );
        }
        for recipe in &self.culinary.cutting_recipes {
            let signature = InputSignature::machine(
                "farmersdelight:cutting_board",
                &self.signature_token(&recipe.ingredient),
            );
            self.recipe_conflicts.register(
                signature,
                RecipeCandidate {
                    recipe_id: recipe.id.clone(),
                    output_item: recipe
                        .results
                        .first()
                        .map(|out| out.item.clone())
                        .unwrap_or_default(),
                    output_count: recipe.results.first().map(|out| out.count).unwrap_or(1),
                    mod_namespace: recipe
                        .id
                        .split(':')
                        .next()
                        .unwrap_or("minecraft")
                        .to_string(),
                },
            );
        }
    }

    /// Resolve one recipe lookup through the conflict index: when several
    /// registered candidates claim `signature`, the deterministic ranker
    /// picks the canonical one (vanilla first). `None` signature candidates
    /// fall through untouched — no conflicts registered yet.
    fn recipe_conflict_choice(&self, signature: String) -> Option<String> {
        self.recipe_conflicts
            .resolve(&signature, 0)
            .map(|choice| choice.selected.recipe_id.clone())
    }

    fn hook_bindings(
        &self,
        hook: StandardEventHook,
    ) -> impl Iterator<Item = &(String, LiftedBinding)> {
        let bindings = if self.active {
            self.lifted_hooks.as_slice()
        } else {
            &[]
        };
        bindings
            .iter()
            .filter(move |(_, binding)| binding.hook == hook)
    }

    /// `*.jar` members of `dir`, in sorted basename order (deterministic scan
    /// and report order).
    fn jar_listing(dir: &std::path::Path) -> Vec<(String, std::path::PathBuf)> {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut jars: Vec<(String, std::path::PathBuf)> = rd
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_type().map(|t| t.is_file()).unwrap_or(false))
            .filter_map(|entry| {
                let name = entry.file_name().to_str()?.to_string();
                (name.len() > 4 && name[name.len() - 4..].eq_ignore_ascii_case(".jar"))
                    .then_some((name, entry.path()))
            })
            .collect();
        jars.sort();
        jars
    }

    fn discover_loot_layers(
        &mut self,
        bounded_jars: &[(String, Vec<u8>)],
        adapted: &[LiveAdaptedJar],
    ) -> (Vec<LootDataLayer>, LiveLootSourceTexts, BTreeSet<String>) {
        let mut mod_layers = Vec::new();
        let mut raw_by_layer_path = LiveLootSourceTexts::new();
        let mut loot_ids = BTreeSet::new();
        for planned in &self.dual_loader.unified_mods {
            if !self.verified_jar(&planned.jar_name, adapted) {
                continue;
            }
            let Some((_, bytes)) = bounded_jars
                .iter()
                .find(|(name, _)| name == &planned.jar_name)
            else {
                continue;
            };
            let loot_entries = live_mod_zip_members(
                bytes,
                &|path| {
                    path.starts_with("data/")
                        && path.ends_with(".json")
                        && (path.contains("/loot_table/")
                            || path.contains("/loot_tables/")
                            || path.contains("/loot_modifier/")
                            || path.contains("/loot_modifiers/"))
                },
                4096,
                2 * 1024 * 1024,
                32 * 1024 * 1024,
            );
            match loot_entries {
                Ok(entries) => {
                    if !entries.is_empty() {
                        for entry in &entries {
                            if let Some(id) = live_loot_table_id_from_path(&entry.path) {
                                loot_ids.insert(id);
                            }
                            if let Ok(text) = String::from_utf8(entry.bytes.clone()) {
                                raw_by_layer_path
                                    .insert((planned.mod_id.clone(), entry.path.clone()), text);
                            }
                        }
                        mod_layers.push(LootDataLayer::new(
                            planned.mod_id.clone(),
                            LootLayerKind::Mod,
                            entries,
                        ));
                    }
                }
                Err(error) => self.loot_diagnostics.push(format!(
                    "{}: loot data scan rejected: {error}",
                    planned.jar_name
                )),
            }
            match live_mod_class_members(bytes) {
                Ok(classes) => {
                    let report = detect_bytecode_loot_hooks(&planned.mod_id, &classes);
                    if report.requires_jvm_offload_for_loot {
                        self.loot_diagnostics.push(format!(
                            "{}: Java bytecode loot hooks detected ({}); JSON loot overlay is incomplete and JVM offload is required for exact behavior",
                            planned.mod_id,
                            report.hooks_detected.len()
                        ));
                        self.loot_provenance.record_action(
                            DiffDomain::LootModifier,
                            format!("{}:bytecode_loot_hooks", planned.mod_id),
                            planned.mod_id.clone(),
                            ProvenanceAction::ModifiedByGlm,
                            format!(
                                "{} uses Java-only loot hooks; not reproduced by the declarative engine",
                                planned.mod_id
                            ),
                            None,
                        );
                        self.bytecode_loot_hooks.push(report);
                    }
                }
                Err(error) => self.loot_diagnostics.push(format!(
                    "{}: bytecode loot hook scan rejected: {error}",
                    planned.jar_name
                )),
            }
        }

        (mod_layers, raw_by_layer_path, loot_ids)
    }

    fn ingest_admitted_loot_layers(
        &mut self,
        bounded_jars: &[(String, Vec<u8>)],
        adapted: &[LiveAdaptedJar],
    ) {
        self.previous_loot_provenance = self.loot_provenance.clone();
        self.loot_provenance = ProvenanceDiffLedger::new();
        self.loot_tables_raw.clear();
        self.loot_diagnostics.clear();
        self.bytecode_loot_hooks.clear();
        let (mod_layers, raw_by_layer_path, loot_ids) =
            self.discover_loot_layers(bounded_jars, adapted);

        let vanilla_entries: Vec<_> = loot_ids
            .iter()
            .filter_map(|id| {
                let json = crate::chest_loot::vanilla_loot_table_json(id)?;
                let (ns, path) = id.split_once(':').unwrap_or(("minecraft", id));
                Some(LootDataEntry::new(
                    format!("data/{ns}/loot_table/{path}.json"),
                    json.as_bytes().to_vec(),
                ))
            })
            .collect();
        let mut overlay_layers = Vec::new();
        if !vanilla_entries.is_empty() {
            overlay_layers.push(LootDataLayer::new(
                "vanilla",
                LootLayerKind::Vanilla,
                vanilla_entries,
            ));
        }
        overlay_layers.extend(mod_layers.iter().cloned());

        match ModLootOverlayIndex::ingest_layers(&overlay_layers) {
            Ok(index) => {
                for record in index.provenance().records() {
                    self.loot_provenance.record(record.clone());
                }
                self.loot_diagnostics
                    .extend(index.diagnostics().iter().cloned());
                for (id, table) in index.tables() {
                    let key = (table.source_layer.clone(), table.path.clone());
                    if let Some(raw) = raw_by_layer_path.get(&key) {
                        self.loot_tables_raw.insert(id.clone(), raw.clone());
                    }
                }
                self.loot_overlay = index;
            }
            Err(error) => {
                self.loot_overlay = ModLootOverlayIndex::new();
                self.loot_diagnostics
                    .push(format!("loot table overlay rejected: {error}"));
            }
        }
        match GlobalLootModifierEngine::ingest_layers(&mod_layers) {
            Ok(engine) => {
                for record in engine.provenance().records() {
                    self.loot_provenance.record(record.clone());
                }
                self.loot_diagnostics
                    .extend(engine.diagnostics().iter().cloned());
                self.glm_engine = engine;
            }
            Err(error) => {
                self.glm_engine = GlobalLootModifierEngine::new();
                self.loot_diagnostics
                    .push(format!("global loot modifier ingest rejected: {error}"));
            }
        }
        for diagnostic in &self.loot_diagnostics {
            eprintln!("[live-mods] loot: {diagnostic}");
        }
        self.loot_reload_diff = self
            .loot_provenance
            .diff_summary_against(&self.previous_loot_provenance);
    }

    fn register_admitted_create_addons(
        &mut self,
        bounded_jars: &[(String, Vec<u8>)],
        adapted: &[LiveAdaptedJar],
    ) {
        // Both inputs feed only the `create-offload` addon pass below.
        #[cfg(not(feature = "create-offload"))]
        let _ = (bounded_jars, adapted);
        self.addon_unsupported_serializers.clear();
        #[cfg(feature = "create-offload")]
        let flagship = live_mod_flagship_ids();
        #[cfg(feature = "create-offload")]
        for planned in &self.dual_loader.unified_mods {
            if flagship.contains(&planned.mod_id)
                || !self.admitted_jars.contains(&planned.jar_name)
            {
                continue;
            }
            let depends_create = planned
                .dependencies
                .iter()
                .any(|dep| flagship.contains(&dep.mod_id));
            let has_create_recipes = adapted.iter().any(|(name, result)| {
                name == &planned.jar_name
                    && result.as_ref().ok().is_some_and(|result| {
                        live_mod_result_verified(result)
                            && result
                                .data_bundle
                                .recipes
                                .iter()
                                .any(|recipe| {
                                    recipe
                                        .recipe_type
                                        .split_once(':')
                                        .is_some_and(|(namespace, _)| flagship.contains(namespace))
                                })
                    })
            });
            if !depends_create && !has_create_recipes {
                continue;
            }
            let Some((_, bytes)) = bounded_jars
                .iter()
                .find(|(name, _)| name == &planned.jar_name)
            else {
                continue;
            };
            let before = aeronautics_bridge()
                .lock()
                .map(|bridge| bridge.unsupported_addon_serializers.clone())
                .unwrap_or_default();
            match aeronautics_bridge_discover_addon_jar([(
                planned.jar_name.as_str(),
                bytes.as_slice(),
            )]) {
                Ok(hidden) => {
                    if hidden != 0 {
                        eprintln!(
                            "[live-mods] create addon {}: hid {} ore/chest state ids",
                            planned.mod_id, hidden
                        );
                    }
                }
                Err(error) => eprintln!(
                    "[live-mods] create addon {} rejected: {error}",
                    planned.mod_id
                ),
            }
            let after = aeronautics_bridge()
                .lock()
                .map(|bridge| bridge.unsupported_addon_serializers.clone())
                .unwrap_or_default();
            for serializer in after.difference(&before) {
                eprintln!(
                    "[live-mods] create addon {}: unsupported recipe serializer {}",
                    planned.mod_id, serializer
                );
                self.addon_unsupported_serializers
                    .insert(serializer.clone());
            }
        }
    }

    fn read_bounded_jars(jars: &[(String, std::path::PathBuf)]) -> Vec<(String, Vec<u8>)> {
        let mut bounded_jars = Vec::new();
        let mut aggregate_bytes = 0u64;
        for (file_name, path) in jars {
            let Ok(metadata) = std::fs::metadata(path) else {
                eprintln!("[live-mods] {file_name}: cannot stat JAR — rejected");
                continue;
            };
            aggregate_bytes = aggregate_bytes.saturating_add(metadata.len());
            if metadata.len() > lmb_sync::MAX_MOD_JAR_BYTES {
                eprintln!("[live-mods] {file_name}: exceeds per-JAR byte budget — rejected");
                continue;
            }
            if aggregate_bytes > MAX_MODS_DIR_AGGREGATE_BYTES {
                eprintln!(
                    "[live-mods] {file_name}: aggregate mods/ input exceeds the {MAX_MODS_DIR_AGGREGATE_BYTES}-byte pack budget — rejected"
                );
                continue;
            }
            match std::fs::read(path) {
                Ok(bytes) => bounded_jars.push((file_name.clone(), bytes)),
                Err(error) => eprintln!("[live-mods] {file_name}: cannot read JAR: {error}"),
            }
        }

        bounded_jars
    }

    fn apply_dependency_admission(&mut self, plan: &DualLoaderPlan) {
        let (admitted_jars, admitted_mod_ids, admission_diagnostics) =
            strict_dependency_admission(plan);
        self.admitted_jars = admitted_jars;
        self.admitted_mod_ids = admitted_mod_ids;
        self.dependency_resolution = plan.resolution.clone();
        self.load_order = live_mod_mod_load_order(plan);
        if !self.load_order.is_empty() {
            eprintln!("[live-mods] load order: {}", self.load_order.join(" -> "));
        }
        for line in &admission_diagnostics {
            eprintln!("[live-mods] admission: {line}");
        }
        eprintln!(
            "[live-mods] dependency admission: {} admitted, {} client-only, {} superseded, {} rejected, {} duplicate ids, {} missing deps",
            self.admitted_jars.len(),
            plan.skipped_client_only.len(),
            plan.skipped_superseded.len(),
            plan.rejected_jars.len(),
            plan.duplicate_conflicts.len(),
            plan.missing_dependencies.len(),
        );
        for rejected in &plan.rejected_jars {
            eprintln!(
                "[live-mods] rejected {}: {}",
                rejected.jar_name, rejected.reason
            );
        }
        for conflict in &plan.duplicate_conflicts {
            eprintln!(
                "[live-mods] duplicate id {}: {:?}",
                conflict.mod_id, conflict.jar_names
            );
        }
        for missing in &plan.missing_dependencies {
            eprintln!(
                "[live-mods] {} requires missing {} ({})",
                missing.mod_id,
                missing.required_mod_id,
                missing.version_range.as_deref().unwrap_or("unspecified"),
            );
        }
    }

    fn adapt_jars(
        dir: &std::path::Path,
        jars: &[(String, std::path::PathBuf)],
    ) -> Vec<LiveAdaptedJar> {
        let options = AutoAdaptOptions {
            target: LIVE_MOD_MC_TARGET,
            flagship_mod_ids: live_mod_flagship_ids(),
            ..AutoAdaptOptions::default()
        };
        // Adaptation is diagnostic until admission admits a JAR. The full-directory
        // pass is fail-closed, so a corrupt member retries per JAR exactly as before.
        match auto_adapt_mods_dir(dir, &options) {
            Ok(report) => {
                for note in &report.audit_notes {
                    eprintln!("[live-mods] auto-adapt: {note}");
                }
                report
                    .jars
                    .into_iter()
                    .map(|result| (result.jar.clone(), Ok(result)))
                    .collect()
            }
            Err(error) => {
                eprintln!(
                    "[live-mods] auto-adaptation of {} failed ({error}); retrying per JAR",
                    dir.display()
                );
                jars.iter()
                    .map(|(name, path)| (name.clone(), auto_adapt_jar(path, &options)))
                    .collect()
            }
        }
    }

    fn verified_jar(&self, file_name: &str, adapted: &[LiveAdaptedJar]) -> bool {
        self.admitted_jars.contains(file_name)
            && adapted.iter().any(|(name, result)| {
                name == file_name && result.as_ref().ok().is_some_and(live_mod_result_verified)
            })
    }

    fn adopt_adapted_jars(&mut self, adapted: &[LiveAdaptedJar], plan: &DualLoaderPlan) {
        let skipped: BTreeSet<_> = plan
            .skipped_superseded
            .iter()
            .chain(&plan.skipped_client_only)
            .map(|jar| jar.jar_name.as_str())
            .collect();
        // Adoption follows the dependency-first load order, not the directory
        // listing: a JAR that declares `before = [...]` contributes its content
        // (bundles, lifted hooks, registry plan rows) ahead of the mod it
        // orders against, whatever its file name sorts to.
        let positions: BTreeMap<String, usize> = self
            .load_order
            .iter()
            .enumerate()
            .map(|(index, mod_id)| (mod_id.clone(), index))
            .collect();
        let mut ranked: Vec<&LiveAdaptedJar> = adapted.iter().collect();
        ranked.sort_by(|(first_name, first), (second_name, second)| {
            live_mod_adoption_rank(first.as_ref().ok(), first_name, &positions)
                .cmp(&live_mod_adoption_rank(
                    second.as_ref().ok(),
                    second_name,
                    &positions,
                ))
                .then_with(|| first_name.cmp(second_name))
        });
        for (file_name, result) in ranked {
            let solver_admitted = self.admitted_jars.contains(file_name);
            match result {
                Ok(result) if solver_admitted && live_mod_result_verified(result) => {
                    self.adopt_jar_result(file_name, result)
                }
                Ok(result) => {
                    let reason = if result.tier == AdaptationTier::AutoSkipped
                        && (solver_admitted || skipped.contains(file_name.as_str()))
                    {
                        // Record the skip without adopting any content from the JAR.
                        result.audit_notes.join("; ")
                    } else if !solver_admitted {
                        "dependency admission rejected this JAR before activation".to_string()
                    } else {
                        format!(
                            "adaptation tier {} is not a verified native/Tier-2 activation: {}",
                            result.tier.as_str(),
                            result.blockers.join("; ")
                        )
                    };
                    eprintln!("[live-mods] {file_name}: {reason}");
                    self.reports
                        .push(LiveModJarReport::from_result(file_name, result, reason));
                }
                Err(error) => {
                    eprintln!("[live-mods] {file_name}: {error}");
                    let mod_id = live_mod_file_stem(file_name);
                    self.reports.push(LiveModJarReport {
                        file_name: file_name.clone(),
                        mod_id,
                        tier: AdaptationTier::Tier3FallbackRequired,
                        diagnostic: error.clone(),
                        classes_scanned: 0,
                        mixin_sites: 0,
                        skipped_client_mixins: 0,
                    });
                }
            }
        }
    }

    /// Build the one authoritative modded block table and the `MRS1` plan that
    /// projects it.
    ///
    /// JAR-first: every admitted JAR's harvested `assets/**/blockstates/*.json`
    /// table (all namespaces — `create:*` and arbitrary modpack namespaces
    /// alike) is merged onto the Create catalog seed, and the frozen
    /// [`create_adapter::blockstates::JarFirstRegistry`] is published for the
    /// dense server table *and* projected into the plan. One id per
    /// `namespace:path`, on every consumer, with the catalog arm named
    /// `Provenance::NameFallback` and counted.
    fn build_registry_plan(&mut self, dir: &std::path::Path, adapted: &[LiveAdaptedJar]) {
        let admitted_results: Vec<_> = adapted
            .iter()
            .filter_map(|(name, result)| {
                result
                    .as_ref()
                    .ok()
                    .filter(|result| {
                        self.admitted_jars.contains(name) && live_mod_result_verified(result)
                    })
                    .cloned()
            })
            .collect();
        if admitted_results.is_empty() {
            self.registry_plan = None;
            live_mod_publish_block_registry(None);
            return;
        }
        let report = ModsDirAdaptationReport {
            dir: dir.display().to_string(),
            jars: admitted_results,
            non_jar_entries: 0,
            audit_notes: Vec::new(),
            dependency_resolution: Some(self.dependency_resolution.clone()),
            dependency_recovery: Vec::new(),
        };
        // One union table over every admitted JAR. Two JARs may not disagree
        // about one block's property table; that conflict is what
        // `from_auto_adapt` refuses, and the projection must refuse it too.
        let mut blockstates: BTreeMap<String, Vec<mod_adapter_core::blockstates::PropertyDef>> =
            BTreeMap::new();
        let mut conflict: Option<String> = None;
        for jar in &report.jars {
            for (block_id, properties) in &jar.data_bundle.blockstates {
                match blockstates.get(block_id) {
                    Some(existing) if existing != properties => {
                        conflict = Some(block_id.clone());
                    }
                    Some(_) => {}
                    None => {
                        blockstates.insert(block_id.clone(), properties.clone());
                    }
                }
            }
        }
        if let Some(block_id) = conflict {
            eprintln!(
                "[live-mods] MRS1 registry plan rejected: {:?}",
                mod_adapter_core::live_registry_bridge::RegistryPlanError::ConflictingBlockDefinition(
                    block_id
                )
            );
            self.registry_plan = None;
            live_mod_publish_block_registry(None);
            return;
        }
        // The catalog seed only participates while the flagship Create adapter
        // is armed; an unarmed adapter must never invent `create:*` blocks.
        let seed = if live_create_enabled() {
            create_adapter::blockstates::core_create_block_defs()
        } else {
            Vec::new()
        };
        let built = match create_adapter::blockstates::create_jar_first_registry(
            create_adapter::blockstates::DEFAULT_BASE_STATE_ID,
            &seed,
            &blockstates,
        ) {
            Ok(built) => built,
            Err(error) => {
                eprintln!("[live-mods] JAR-first block table rejected: {error:?}");
                self.registry_plan = None;
                live_mod_publish_block_registry(None);
                return;
            }
        };
        match UnifiedModRegistryPlan::from_block_registry(
            create_adapter::blockstates::DEFAULT_BASE_STATE_ID,
            LIVE_MRS_GENERIC_ITEM_BASE,
            built.registry(),
            &report,
        ) {
            Ok(plan) => {
                live_mod_publish_block_registry(Some(built));
                self.registry_plan = Some(plan);
            }
            Err(error) => {
                eprintln!("[live-mods] MRS1 registry plan rejected: {error:?}");
                self.registry_plan = None;
                live_mod_publish_block_registry(None);
            }
        }
    }

    fn load_admitted_jar_data(
        &mut self,
        bounded_jars: &[(String, Vec<u8>)],
        adapted: &[LiveAdaptedJar],
        plan: &DualLoaderPlan,
    ) {
        // A fresh scan owns a fresh machine catalog: the rows and the machine
        // bindings are exactly this pass's admitted JAR set, never a merge over
        // a previous scan's content.
        *live_machine_catalog()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = LiveMachineCatalog::default();
        let culinary_live: BTreeSet<_> = adapted
            .iter()
            .filter_map(|(name, result)| {
                result
                    .as_ref()
                    .ok()
                    .filter(|r| r.culinary.is_some())
                    .map(|_| name.as_str())
            })
            .collect();
        for (file_name, bytes) in bounded_jars {
            if !self.verified_jar(file_name, adapted) {
                continue;
            }
            if culinary_live.contains(file_name.as_str()) {
                if let Err(error) = self.culinary.load_from_jar_bytes(bytes) {
                    eprintln!("[live-mods] {file_name}: culinary scan skipped: {error:?}");
                }
            }
            if let Err(error) = self.unified_tags.ingest_jar_bytes(bytes, file_name) {
                eprintln!("[live-mods] {file_name}: unified tag scan skipped: {error}");
            }
            if plan
                .unified_mods
                .iter()
                .any(|entry| entry.jar_name == *file_name)
            {
                self.load_damage_hooks(file_name, bytes);
            }
            // MJC1: the JAR's `data/` recipes plus its `.class` registration and
            // recipe-type facts become the machine catalog every live machine
            // reads — rows from the datapack, `block -> recipe type` bindings
            // from the bytecode. A class scan the extractor rejects is reported
            // and the JAR keeps its datapack-only facts.
            if let Some(result) = adapted.iter().find_map(|(name, result)| {
                (name == file_name)
                    .then_some(result)
                    .and_then(|result| result.as_ref().ok())
            }) {
                let namespace = result
                    .mod_id()
                    .map_or_else(|| live_mod_file_stem(file_name), str::to_string);
                let facts = mod_adapter_core::auto_adapter::extract_jar_registration_facts(
                    bytes, file_name, &namespace,
                )
                .unwrap_or_else(|error| {
                    eprintln!(
                        "[live-mods] {file_name}: class fact scan unavailable ({error}) — \
                         machine bindings fall back to the JAR's datapack facts"
                    );
                    mod_adapter_core::block_behavior::JarBehaviorFacts {
                        namespace: namespace.clone(),
                        ..Default::default()
                    }
                });
                live_machine_catalog()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .fold(&result.data_bundle, &namespace, file_name, &facts);
            }
        }
        eprintln!(
            "[live-mods] dual-loader: {} unified, {} client-only, {} superseded, {} rejected, {} duplicate ids, {} missing deps, {} verified damage hooks",
            plan.unified_mods.len(),
            plan.skipped_client_only.len(),
            plan.skipped_superseded.len(),
            plan.rejected_jars.len(),
            plan.duplicate_conflicts.len(),
            plan.missing_dependencies.len(),
            self.damage_hooks.len(),
        );
    }

    /// Solve dependency admission before publishing any JAR content.
    fn scan_mods_dir(&mut self, dir: &std::path::Path) {
        if !dir.is_dir() {
            eprintln!(
                "[live-mods] MEGU_MODS_DIR {} is not a directory — mod scan skipped",
                dir.display()
            );
            return;
        }
        self.scan_bundles_dir(dir);
        let jars = Self::jar_listing(dir);
        let bounded_jars = Self::read_bounded_jars(&jars);
        let plan = plan_dual_loader_mods_dir(
            bounded_jars
                .iter()
                .map(|(name, bytes)| (name.as_str(), bytes.as_slice())),
        );
        self.apply_dependency_admission(&plan);
        let adapted = Self::adapt_jars(dir, &jars);
        self.adopt_adapted_jars(&adapted, &plan);
        self.build_registry_plan(dir, &adapted);
        self.load_admitted_jar_data(&bounded_jars, &adapted, &plan);
        self.dual_loader = plan;
        self.ingest_admitted_loot_layers(&bounded_jars, &adapted);
        self.register_admitted_create_addons(&bounded_jars, &adapted);
        publish_live_mod_loot_underlay(&self.loot_tables_raw);

        for domain in [TagDomain::Item, TagDomain::Block] {
            for (tag_id, members) in self.unified_tags.export_flat(domain) {
                self.culinary
                    .tags
                    .entry(tag_id)
                    .or_default()
                    .extend(members);
            }
        }
        self.registry_revision = self.registry_revision.wrapping_add(1);
        self.mrs1_cache = None;
        self.rebuild_recipe_conflicts();
        self.log_boot_report(jars.len());
    }

    /// Load validated declarative bundles from mods/ and mods/adapted/.
    /// Invalid, incompatible and duplicate bundle ids have no runtime effect.
    fn scan_bundles_dir(&mut self, dir: &std::path::Path) {
        const MAX_BUNDLE_BYTES: u64 = 4 * 1024 * 1024;
        let mut paths = Vec::new();
        for root in [dir.to_path_buf(), dir.join("adapted")] {
            let Ok(entries) = std::fs::read_dir(root) else {
                continue;
            };
            let mut root_paths = Vec::new();
            for entry in entries.flatten() {
                let path = entry.path();
                if entry.file_type().is_ok_and(|ty| ty.is_file())
                    && path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|name| name.ends_with(".bundle.json"))
                {
                    root_paths.push(path);
                }
            }
            root_paths.sort();
            paths.extend(root_paths);
        }
        for path in paths {
            let parsed = (|| -> Result<DeclarativeModBundle, String> {
                let metadata = std::fs::metadata(&path).map_err(|e| e.to_string())?;
                if metadata.len() > MAX_BUNDLE_BYTES {
                    return Err("bundle exceeds 4 MiB limit".to_string());
                }
                let json = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
                DeclarativeModBundle::from_json(&json).map_err(|e| e.to_string())
            })();
            match parsed {
                Ok(bundle) => self.install_bundle(&bundle, &path.display().to_string()),
                Err(error) => {
                    eprintln!("[live-mods] bundle {} rejected: {error}", path.display())
                }
            }
        }
        self.barriers = self.unified.progression_engine();
    }

    /// Install one validated `megu-mod-bundle/1` document into the
    /// unified runtime — the single registration path shared by standalone
    /// `*.bundle.json` files and bundles the auto-adapter synthesized for
    /// native JARs. First mod id wins (an operator's standalone bundle
    /// beats a synthesized minimal one), barriers refresh on success.
    fn install_bundle(&mut self, bundle: &DeclarativeModBundle, origin: &str) {
        if self
            .unified
            .installed_mod_ids()
            .iter()
            .any(|id| id == &bundle.mod_id)
        {
            eprintln!(
                "[live-mods] bundle {origin}: duplicate mod id {} — skipped",
                bundle.mod_id
            );
            return;
        }
        match self.unified.register_bundle(bundle, LIVE_MOD_MC_TARGET) {
            Ok(receipt) => {
                eprintln!(
                    "[live-mods] native bundle {} ({origin}): {} portals, {} progression barriers, {} regions, {} creatures, {} channels",
                    receipt.mod_id, receipt.portals_installed, receipt.progression_barriers_installed,
                    receipt.biome_regions_installed, receipt.creatures_installed,
                    receipt.custom_channels_declared,
                );
                self.barriers = self.unified.progression_engine();
            }
            Err(error) => eprintln!("[live-mods] bundle {origin} rejected: {error}"),
        }
    }

    /// Fold one [`JarAdaptationResult`] into the live suite: install the
    /// emitted bundle, aggregate the culinary stats, arm the lifted hook
    /// bindings, and record the audit/summary rows the boot report reads.
    /// Called only for solver-admitted, verified native/Tier-2 JARs.
    fn adopt_jar_result(&mut self, file_name: &str, result: &JarAdaptationResult) {
        if let Some(bundle) = &result.bundle {
            self.install_bundle(bundle, file_name);
        }
        // XMOD1: fold this JAR's extracted `data/<ns>/tags/**` table into the
        // shared index — equivalent to merging `result.data_bundle
        // .unified_tag_index()`; `data_bundle.tags` already carries
        // Jar-in-Jar inner-JAR tag files folded in by the extractor.
        self.unified_tags
            .merge_auto_adapter_tags(&result.data_bundle.tags);
        if let Some(stats) = &result.culinary {
            let agg = &mut self.culinary_stats;
            agg.jar_members += stats.jar_members;
            agg.data_files += stats.data_files;
            agg.cooking_recipes += stats.cooking_recipes;
            agg.cutting_recipes += stats.cutting_recipes;
            agg.skipped_recipes += stats.skipped_recipes;
            agg.tag_files += stats.tag_files;
            agg.tag_values += stats.tag_values;
            agg.loot_modifiers += stats.loot_modifiers;
            agg.food_specs += stats.food_specs;
        }
        let diagnostic = if result.blockers.is_empty() {
            result.audit_notes.join("; ")
        } else {
            result.blockers.join("; ")
        };
        let report = LiveModJarReport::from_result(file_name, result, diagnostic);
        let mod_id = &report.mod_id;
        let lifted_hooks = if result.tier == AdaptationTier::Tier2LiftedShim {
            result
                .mixin_scan
                .as_ref()
                .map(|scan| live_lifted_bindings(&scan.verdict).to_vec())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        self.lifted_hooks.extend(
            lifted_hooks
                .iter()
                .cloned()
                .map(|hook| (mod_id.clone(), hook)),
        );
        if result.tier != AdaptationTier::AutoSkipped {
            self.auto_adapted.push(AutoAdaptedModSummary {
                file_name: file_name.to_string(),
                mod_id: mod_id.clone(),
                tier: result.tier,
                lifted_hooks,
                cooking_recipes: result
                    .culinary
                    .as_ref()
                    .map(|s| s.cooking_recipes)
                    .unwrap_or_default(),
                cutting_recipes: result
                    .culinary
                    .as_ref()
                    .map(|s| s.cutting_recipes)
                    .unwrap_or_default(),
                tag_files: result
                    .culinary
                    .as_ref()
                    .map(|s| s.tag_files)
                    .unwrap_or_default(),
                tag_values: result
                    .culinary
                    .as_ref()
                    .map(|s| s.tag_values)
                    .unwrap_or_default(),
            });
        }
        self.reports.push(report);
    }

    /// Install only an explicitly named damage entrypoint after full static
    /// verification. The archive scanner enforces ZIP and decoded-size bounds.
    fn load_damage_hooks(&mut self, jar_name: &str, jar: &[u8]) {
        const DAMAGE_DESCRIPTOR: &str = "(Lmegu/api/Event;)V";
        let classes = match live_mod_class_members(jar) {
            Ok(classes) => classes,
            Err(reason) => {
                eprintln!("[live-mods] {jar_name}: class scan rejected: {reason}");
                return;
            }
        };
        for (class_name, bytes) in classes {
            if self.damage_hooks.len() >= 128 {
                eprintln!("[live-mods] damage hook count bound reached ({jar_name})");
                return;
            }
            let Ok(parsed) = parse_class_methods(&bytes) else {
                continue;
            };
            if !parsed
                .methods
                .iter()
                .any(|m| m.name == "onDamage" && m.descriptor == DAMAGE_DESCRIPTOR)
            {
                continue;
            }
            match verify_subset_method(&parsed, "onDamage", DAMAGE_DESCRIPTOR) {
                Ok(method) => self.damage_hooks.push(method),
                Err(error) => {
                    eprintln!("[live-mods] {jar_name} {class_name}: damage hook rejected: {error}")
                }
            }
        }
    }

    /// Replace the state of a pot after an inventory/heat/world interaction.
    /// Inserting a sleeping pot adds no deadline to the tick scheduler.
    fn set_cooking_pot(&mut self, key: (DimId, i32, i32, i32), pot: CookingPotState, tick: u64) {
        if let Some(previous) = self.cooking_pots.get(&key) {
            if let Some(deadline) = previous
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pot()
                .next_completion_tick
            {
                self.cooking_deadlines
                    .remove(&(deadline, key.0, key.1, key.2, key.3));
            }
        }
        let adapter = self
            .cooking_pots
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(CookingPotItemAdapter::new())))
            .clone();
        {
            let mut guard = adapter.lock().unwrap_or_else(|e| e.into_inner());
            *guard.pot_mut() = pot;
            guard.pot_mut().refresh(&self.culinary, tick);
            if let Some(deadline) = guard.pot().next_completion_tick {
                self.cooking_deadlines
                    .insert((deadline, key.0, key.1, key.2, key.3));
            }
        }
        // XMOD1: the canonical adapter doubles as this cell's live bus
        // endpoint — items a Create duct or foreign mod pushes through
        // `live_cap_insert_item`/`live_cap_bus_step` land in the same pot
        // the scheduler just armed.
        live_cap_bus_guard().register_item_handler(
            live_cap_coord(key.0, key.1, key.2, key.3),
            Box::new(LiveSharedItemEndpoint { inner: adapter }),
        );
        live_cap_bus_arm();
    }

    /// Re-arm `key`'s completion deadline after its slots changed outside
    /// [`Self::set_cooking_pot`] — the bus-faced path
    /// (`live_cap_notify_pot_fed`) funnels here so an ingredient a duct
    /// pushed in wakes a sleeping pot exactly like a manual insert.
    fn refresh_cooking_pot(&mut self, key: (DimId, i32, i32, i32), tick: u64) {
        let Some(adapter) = self.cooking_pots.get(&key).cloned() else {
            return;
        };
        let mut guard = adapter.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = guard.pot().next_completion_tick {
            self.cooking_deadlines
                .remove(&(old, key.0, key.1, key.2, key.3));
        }
        guard.pot_mut().refresh(&self.culinary, tick);
        if let Some(deadline) = guard.pot().next_completion_tick {
            self.cooking_deadlines
                .insert((deadline, key.0, key.1, key.2, key.3));
        }
    }

    fn tick_cooking_pots(&mut self, tick: u64) -> Vec<((DimId, i32, i32, i32), CookResult)> {
        let mut completed = Vec::new();
        // With no active pots this checks one empty BTreeSet and returns.
        while let Some(&(deadline, dim, x, y, z)) = self.cooking_deadlines.first() {
            if deadline > tick {
                break;
            }
            self.cooking_deadlines.pop_first();
            let key = (dim, x, y, z);
            let Some(adapter) = self.cooking_pots.get(&key).cloned() else {
                continue;
            };
            let mut guard = adapter.lock().unwrap_or_else(|e| e.into_inner());
            if guard.pot().next_completion_tick != Some(deadline) {
                continue;
            }
            if let Some(result) = guard.advance_to(tick, &self.culinary) {
                completed.push((key, result));
            }
            if let Some(next) = guard.pot().next_completion_tick {
                self.cooking_deadlines.insert((next, dim, x, y, z));
            }
        }
        completed
    }

    /// Startup report: one line per adaptation tier, then per-mod detail
    /// for anything needing operator attention (lifted and unliftable
    /// alike).
    fn log_boot_report(&self, jars_seen: usize) {
        if self.reports.is_empty() {
            eprintln!("[live-mods] mods dir scanned: {jars_seen} jar(s), none classified");
            return;
        }
        let count = |tier: AdaptationTier| self.reports.iter().filter(|r| r.tier == tier).count();
        eprintln!(
            "[live-mods] {jars_seen} jar(s): {} auto-skipped, {} native-bundle, {} tier2-shim, {} tier3",
            count(AdaptationTier::AutoSkipped),
            count(AdaptationTier::NativeBundle),
            count(AdaptationTier::Tier2LiftedShim),
            count(AdaptationTier::Tier3FallbackRequired),
        );
        let stats = &self.culinary_stats;
        if stats.cooking_recipes + stats.cutting_recipes + stats.loot_modifiers + stats.food_specs
            > 0
        {
            eprintln!(
                "[live-mods] culinary: {} cooking, {} cutting, {} loot modifiers, {} food specs, {} tag values",
                stats.cooking_recipes,
                stats.cutting_recipes,
                stats.loot_modifiers,
                stats.food_specs,
                stats.tag_values,
            );
        }
        for report in &self.reports {
            let skipped = if report.skipped_client_mixins > 0 {
                format!(
                    ", {} client-only mixin(s) skipped",
                    report.skipped_client_mixins
                )
            } else {
                String::new()
            };
            match report.tier {
                AdaptationTier::Tier3FallbackRequired => eprintln!(
                    "[live-mods] {} ({}) tier3: {} classes, {} site(s){} — {}",
                    report.file_name,
                    report.mod_id,
                    report.classes_scanned,
                    report.mixin_sites,
                    skipped,
                    report.diagnostic
                ),
                AdaptationTier::Tier2LiftedShim => eprintln!(
                    "[live-mods] {} ({}) tier2 shim: {} classes, {} site(s){} — {}",
                    report.file_name,
                    report.mod_id,
                    report.classes_scanned,
                    report.mixin_sites,
                    skipped,
                    report.diagnostic
                ),
                _ => {}
            }
        }
        for summary in &self.auto_adapted {
            eprintln!(
                "[live-mods] adapted {} ({}) tier {:?}: {} lifted hook(s), {} cooking + {} cutting recipe(s), {} tag file(s) / {} tag value(s)",
                summary.file_name,
                summary.mod_id,
                summary.tier,
                summary.lifted_hooks.len(),
                summary.cooking_recipes,
                summary.cutting_recipes,
                summary.tag_files,
                summary.tag_values,
            );
        }
    }

    /// Arm the `megu:mod_sync_v1` manifest from an operator JSON file:
    /// `{"entries":[{"mod_id","file_name","download_url","sha256_hex",
    /// "size_bytes"}]}`. Every entry must pass `mod_sync`'s structural +
    /// trusted-CDN validation (plus `MEGU_MOD_SYNC_MIRRORS` hosts) before
    /// the encoded `MSY1` body is installed — an invalid manifest arms
    /// nothing.
    fn arm_mod_sync_json(&mut self, path: &std::path::Path) {
        let result = std::fs::read(path)
            .map_err(|error| format!("cannot read: {error}"))
            .and_then(|bytes| live_mod_sync_manifest_from_json(&bytes));
        let manifest = match result {
            Ok(manifest) => manifest,
            Err(error) => {
                eprintln!("[live-mods] mod sync manifest {}: {error}", path.display());
                return;
            }
        };
        let policy = match std::env::var("MEGU_MOD_SYNC_MIRRORS") {
            Ok(spec) => {
                let mirrors: Vec<&str> = spec
                    .split(',')
                    .map(str::trim)
                    .filter(|h| !h.is_empty())
                    .collect();
                match lmb_sync::SyncPolicy::with_operator_mirrors(&mirrors) {
                    Ok(policy) => policy,
                    Err(error) => {
                        eprintln!("[live-mods] mod sync mirrors rejected: {}", error.reason());
                        return;
                    }
                }
            }
            Err(_) => lmb_sync::SyncPolicy::canonical(),
        };
        for entry in &manifest.entries {
            if let Err(error) = lmb_sync::validate_sync_entry(entry, &policy) {
                eprintln!(
                    "[live-mods] mod sync entry '{}' rejected: {}",
                    entry.mod_id,
                    error.reason()
                );
                return;
            }
        }
        match lmb_sync::encode_sync_manifest(&manifest) {
            Ok(body) => {
                eprintln!(
                    "[live-mods] mod sync manifest armed: {} entr{}",
                    manifest.entries.len(),
                    if manifest.entries.len() == 1 {
                        "y"
                    } else {
                        "ies"
                    }
                );
                self.mod_sync_body = Some(body);
                self.mod_sync_root_hash = Some(lmb_sync::manifest_root_hash(&manifest));
            }
            Err(error) => {
                eprintln!(
                    "[live-mods] mod sync manifest encode failed: {}",
                    error.reason()
                );
            }
        }
    }

    /// Load declarative progression rules from `MEGU_PROGRESSION` JSON:
    /// `{"rules":[{"id","dimension","biomes":[..],"requires":[..],
    /// "block_break":bool,"block_place":bool,"effects":[[id,ticks,amp]],
    /// "damage":[hearts,interval_ticks]}]}`.
    fn load_progression_json(&mut self, path: &std::path::Path) {
        let result = std::fs::read(path)
            .map_err(|error| format!("cannot read: {error}"))
            .and_then(|bytes| live_mod_progression_rules_from_json(&bytes));
        match result {
            Ok(rules) => {
                eprintln!(
                    "[live-mods] progression barriers armed: {} rule(s)",
                    rules.len()
                );
                let mut all_rules = self.unified.progression_rules().to_vec();
                all_rules.extend(rules);
                self.barriers = ProgressionBarrierEngine::new(all_rules);
            }
            Err(error) => {
                eprintln!("[live-mods] progression rules {}: {error}", path.display());
            }
        }
    }
}
