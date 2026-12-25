// SPDX-License-Identifier: LGPL-3.0-or-later

#[cfg(feature = "mod-suite")]
fn live_loot_table_id_from_path(path: &str) -> Option<String> {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() < 4 || parts[0] != "data" {
        return None;
    }
    if parts[2] != "loot_table" && parts[2] != "loot_tables" {
        return None;
    }
    let stem = parts[3..].join("/");
    let stem = stem.strip_suffix(".json")?;
    Some(format!("{}:{stem}", parts[1]))
}

#[cfg(feature = "mod-suite")]
fn live_namespaced_item_name(name: &str) -> String {
    if name.contains(':') {
        name.to_string()
    } else {
        format!("minecraft:{name}")
    }
}

#[cfg(feature = "mod-suite")]
fn live_mod_with_registry_plan<R>(
    resolve: impl FnOnce(&UnifiedModRegistryPlan) -> Option<R>,
) -> Option<R> {
    let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
    resolve(suite.registry_plan.as_ref()?)
}

#[cfg(feature = "mod-suite")]
fn live_mod_registry_item_id(name: &str) -> Option<i64> {
    let canonical = live_namespaced_item_name(name);
    live_mod_with_registry_plan(|plan| {
        plan.items
            .iter()
            .find(|(_, item)| **item == canonical)
            .map(|(id, _)| i64::from(*id))
    })
}

#[cfg(feature = "mod-suite")]
fn live_mod_registry_item_name(item: i64) -> Option<String> {
    let id = u32::try_from(item).ok()?;
    live_mod_with_registry_plan(|plan| plan.resolve_item(id).map(str::to_string))
}

#[cfg(feature = "mod-suite")]
fn inject_live_mod_loot_underlay(content: &mut DatapackContent, tables: &BTreeMap<String, String>) {
    for (key, body) in tables {
        if content.loot_raw.contains_key(key) {
            continue;
        }
        let rel = key.split_once(':').map(|(_, rel)| rel).unwrap_or(key);
        content.read_loot(key.clone(), rel, body);
    }
}

#[cfg(feature = "mod-suite")]
fn apply_live_mod_loot_underlay_to_content(content: &mut DatapackContent) {
    let tables = live_mod_suite()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .loot_tables_raw
        .clone();
    inject_live_mod_loot_underlay(content, &tables);
}

#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn apply_live_mod_loot_underlay_to_content(_content: &mut DatapackContent) {}

#[cfg(feature = "mod-suite")]
fn publish_live_mod_loot_underlay(tables: &BTreeMap<String, String>) {
    if tables.is_empty() {
        return;
    }
    let mut content = DatapackContent::default();
    inject_live_mod_loot_underlay(&mut content, tables);
    let mut loot = loot_tables().lock().unwrap_or_else(|e| e.into_inner());
    let mut raw = raw_loot_tables().lock().unwrap_or_else(|e| e.into_inner());
    let mut mob = mob_loot_tables().lock().unwrap_or_else(|e| e.into_inner());
    for (key, body) in content.loot_raw {
        raw.entry(key).or_insert(body);
    }
    for (key, pools) in content.loot {
        loot.entry(key).or_insert(pools);
    }
    for (etype, pools) in content.mob_loot {
        mob.entry(etype).or_insert(pools);
    }
}

#[cfg(feature = "mod-suite")]
fn live_drop_item_name(item: i64) -> Option<String> {
    item_to_name(item)
        .map(str::to_string)
        .or_else(|| live_mod_registry_item_name(item))
}

#[cfg(feature = "mod-suite")]
fn live_stacks_to_loot_drops(drops: &[Stack]) -> Vec<(LootDropItem, Comps)> {
    drops
        .iter()
        .filter_map(|(item, count, comps)| {
            live_drop_item_name(*item)
                .map(|name| (LootDropItem::new(name, u32::from(*count)), comps.clone()))
        })
        .collect()
}

#[cfg(feature = "mod-suite")]
fn live_loot_drops_to_stacks(
    drops: Vec<LootDropItem>,
    original: &[(LootDropItem, Comps)],
) -> Vec<Stack> {
    drops
        .into_iter()
        .enumerate()
        .filter_map(|(index, drop)| {
            let item =
                name_to_item(&drop.item).or_else(|| live_mod_registry_item_id(&drop.item))?;
            let count = drop.count.clamp(1, u32::from(u8::MAX)) as u8;
            let comps = original
                .get(index)
                .filter(|(old, _)| old.item == drop.item)
                .map(|(_, comps)| comps.clone())
                .unwrap_or_default();
            Some((item, count, comps))
        })
        .collect()
}

#[cfg(feature = "mod-suite")]
fn live_loot_seed_with_context(
    mut seed: u64,
    dim: DimId,
    pos: Option<(i32, i32, i32)>,
    table: &str,
) -> u64 {
    for byte in table.as_bytes() {
        seed = (seed ^ u64::from(*byte)).wrapping_mul(0x1000_0000_01b3);
    }
    seed ^= u64::from(dim.raw()) << 48;
    if let Some((x, y, z)) = pos {
        seed ^= (x as i64 as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
            ^ (y as i64 as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9)
            ^ (z as i64 as u64).wrapping_mul(0x94d0_49bb_1331_11eb);
    }
    seed
}

#[cfg(feature = "mod-suite")]
fn apply_live_mod_loot_modifiers(
    loot_table_id: &str,
    dim: DimId,
    pos: Option<(i32, i32, i32)>,
    killer_is_player: bool,
    held_tool_name: Option<&str>,
    drops: Vec<Stack>,
    seed: u64,
) -> Vec<Stack> {
    let (mut engine, tables, item_tags) = {
        let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
        if !suite.active || suite.glm_engine.active_order().is_empty() {
            return drops;
        }
        (
            suite.glm_engine.clone(),
            suite.loot_tables_raw.clone(),
            suite.unified_tags.export_flat(TagDomain::Item),
        )
    };
    let seed = live_loot_seed_with_context(seed, dim, pos, loot_table_id);
    let original = live_stacks_to_loot_drops(&drops);
    let mut glm_drops: Vec<LootDropItem> = original.iter().map(|(drop, _)| drop.clone()).collect();
    let context = LootModifierContext {
        held_tool: held_tool_name.map(str::to_string),
        item_tags,
        killed_by_player: killer_is_player,
        enchanted_bonus_level: 0,
    };
    let resolver = |table: &str| {
        tables.get(table).map_or_else(Vec::new, |json| {
            live_stacks_to_loot_drops(&roll_loot_table_stacks(json, seed as i64, None))
                .into_iter()
                .map(|(drop, _)| drop)
                .collect()
        })
    };
    let report =
        engine.apply_loot_modifiers(loot_table_id, &context, &mut glm_drops, resolver, seed);
    if !report.fired_modifiers.is_empty() || !report.diagnostics.is_empty() {
        let mut suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
        for modifier in &report.fired_modifiers {
            suite.loot_provenance.record_action(
                DiffDomain::LootTable,
                loot_table_id.to_string(),
                modifier.clone(),
                ProvenanceAction::ModifiedByGlm,
                format!("{modifier} modified {loot_table_id}"),
                None,
            );
        }
        suite.loot_diagnostics.extend(report.diagnostics.clone());
    }
    live_loot_drops_to_stacks(glm_drops, &original)
}

#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn apply_live_mod_loot_modifiers(
    _loot_table_id: &str,
    _dim: DimId,
    _pos: Option<(i32, i32, i32)>,
    _killer_is_player: bool,
    _held_tool_name: Option<&str>,
    drops: Vec<Stack>,
    _seed: u64,
) -> Vec<Stack> {
    drops
}

#[cfg(feature = "mod-suite")]
fn live_json_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(feature = "mod-suite")]
fn live_missing_dependency_plan_json(report: &MissingDependencyPlan) -> String {
    fn strings(values: &[String]) -> String {
        format!(
            "[{}]",
            values
                .iter()
                .map(|v| live_json_escape(v))
                .collect::<Vec<_>>()
                .join(",")
        )
    }
    let missing = report
        .missing_required
        .iter()
        .map(|m| {
            format!(
                "{{\"mod_id\":{},\"required_mod_id\":{},\"version_range\":{}}}",
                live_json_escape(&m.mod_id),
                live_json_escape(&m.required_mod_id),
                m.version_range
                    .as_deref()
                    .map(live_json_escape)
                    .unwrap_or_else(|| "null".into())
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"admitted\":{},\"missing_required\":[{}],\"client_only_skipped\":{},\"modrinth_candidates\":{}}}",
        strings(&report.admitted),
        missing,
        strings(&report.client_only_skipped),
        report.modrinth_candidates.len()
    )
}

#[cfg(feature = "mod-suite")]
fn live_provenance_diff_json() -> String {
    let suite = live_mod_suite().lock().unwrap_or_else(|e| e.into_inner());
    let diff = suite.loot_reload_diff;
    let hooks = suite
        .bytecode_loot_hooks
        .iter()
        .map(|report| {
            format!(
                "{{\"mod_id\":{},\"hooks_detected\":{},\"requires_jvm_offload_for_loot\":{}}}",
                live_json_escape(&report.mod_id),
                report.hooks_detected.len(),
                report.requires_jvm_offload_for_loot
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let diagnostics = suite
        .loot_diagnostics
        .iter()
        .map(|line| live_json_escape(line))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"schema\":\"megu-live-provenance-diff/1\",\"dependency_resolution\":{},\"reload_diff_summary\":{{\"added_recipes\":{},\"overridden_loot_tables\":{},\"active_glm_rules\":{},\"added_tags\":{},\"added_translations\":{},\"conflict_count\":{}}},\"active_glm_modifiers\":{},\"bytecode_loot_hooks\":[{}],\"loot_diagnostics\":[{}],\"provenance\":{}}}",
        live_missing_dependency_plan_json(&suite.dependency_resolution),
        diff.added_recipes,
        diff.overridden_loot_tables,
        diff.active_glm_rules,
        diff.added_tags,
        diff.added_translations,
        diff.conflict_count,
        suite.glm_engine.active_order().len(),
        hooks,
        diagnostics,
        suite.loot_provenance.to_json()
    )
}

#[cfg(not(feature = "mod-suite"))]
#[inline(always)]
fn live_provenance_diff_json() -> String {
    "{\"schema\":\"megu-live-provenance-diff/1\",\"records\":[],\"conflicts\":[]}".to_string()
}
