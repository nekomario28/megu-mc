// SPDX-License-Identifier: LGPL-3.0-or-later
//! Mod profile staging, soft reload, plamo workers and the resource/shader pack screens.

use super::*;

/// Deterministic content counters captured before/after a soft reload.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SoftReloadSummary {
    pub blocks_delta: i64,
    pub recipes_delta: i64,
    pub loot_overrides: usize,
    pub translations_delta: i64,
    pub generation_id: Option<String>,
}

/// Result of an in-process mod/pack reload. `window_preserved` is a
/// contract marker: this path never destroys or recreates the `winit`
/// window, GPU device, surface, panorama or audio mixer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SoftReloadReport {
    pub summary: SoftReloadSummary,
    pub restarted_integrated_server: bool,
    pub window_preserved: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::window) struct SoftReloadAssetSnapshot {
    pub(in crate::window) block_keys: usize,
    pub(in crate::window) recipes: usize,
    pub(in crate::window) loot_overrides: usize,
    pub(in crate::window) translation_keys: usize,
}

/// Localized one-line Diff UX #4 summary.
pub fn soft_reload_summary_line(
    summary: &SoftReloadSummary,
    lang: megu_ui::state::UiLang,
) -> String {
    let signed = |value: i64| {
        if value >= 0 {
            format!("+{value}")
        } else {
            value.to_string()
        }
    };
    if lang == megu_ui::state::UiLang::Ja {
        format!(
            "再読込: {} ブロック / {} レシピ / {} ja_jpキー",
            signed(summary.blocks_delta),
            signed(summary.recipes_delta),
            signed(summary.translations_delta)
        )
    } else {
        format!(
            "Reloaded: {} blocks / {} recipes / {} ja_jp keys",
            signed(summary.blocks_delta),
            signed(summary.recipes_delta),
            signed(summary.translations_delta)
        )
    }
}

/// Compact transactional profile diff used by rollback/apply toasts.
pub fn profile_activation_diff_line(
    diff: &crate::mod_profile_tx::ProfileActivationDiff,
    lang: megu_ui::state::UiLang,
) -> String {
    let added = diff.added_mods.len();
    let removed = diff.removed_mods.len();
    let updated = diff.updated_mods.len();
    let auto = diff.auto_fetched_deps.len();
    if lang == megu_ui::state::UiLang::Ja {
        format!("プロファイル差分: +{added} / -{removed} / 更新{updated} / 自動取得{auto}")
    } else {
        format!("Profile diff: +{added} / -{removed} / updated {updated} / auto-fetched {auto}")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::window) enum PlamoWorkKind {
    Install,
    Translate,
}

#[derive(Clone, Debug)]
pub(in crate::window) enum PlamoWorkOutcome {
    Installed,
    Translated(crate::mod_translator::TranslationRunSummary),
}

pub(in crate::window) struct PlamoWorker {
    kind: PlamoWorkKind,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<String>>,
    result: Arc<Mutex<Option<Result<PlamoWorkOutcome, String>>>>,
    thread: thread::JoinHandle<()>,
}

impl PlamoWorker {
    fn spawn(
        kind: PlamoWorkKind,
        cache_dir: std::path::PathBuf,
        mods_dir: std::path::PathBuf,
        resourcepacks_dir: std::path::PathBuf,
        preset: crate::mod_translator::Plamo3Preset,
    ) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new(String::new()));
        let result = Arc::new(Mutex::new(None));
        let worker_cancel = Arc::clone(&cancel);
        let worker_progress = Arc::clone(&progress);
        let worker_result = Arc::clone(&result);
        let thread = thread::spawn(move || {
            let outcome = match kind {
                PlamoWorkKind::Install => crate::mod_translator::install_plamo3_model(
                    &cache_dir,
                    preset,
                    &worker_cancel,
                    |file, done, total| {
                        if let Ok(mut label) = worker_progress.lock() {
                            *label = match total {
                                Some(total) if total > 0 => {
                                    format!("{file}: {} / {} bytes", done.min(total), total)
                                }
                                _ => format!("{file}: {done} bytes"),
                            };
                        }
                    },
                )
                .map(|()| PlamoWorkOutcome::Installed),
                PlamoWorkKind::Translate => crate::mod_translator::translate_mods_with_plamo3(
                    &cache_dir,
                    &mods_dir,
                    &resourcepacks_dir,
                    preset,
                    &worker_cancel,
                    |done, total| {
                        if let Ok(mut label) = worker_progress.lock() {
                            *label = format!("translated entries: {done}/{total}");
                        }
                    },
                )
                .map(PlamoWorkOutcome::Translated),
            };
            if let Ok(mut slot) = worker_result.lock() {
                *slot = Some(outcome);
            }
        });
        Self {
            kind,
            cancel,
            progress,
            result,
            thread,
        }
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub(in crate::window) struct MissingDependencyDownloadWorker {
    progress: Arc<Mutex<crate::mod_sync_auto::ModSyncProgress>>,
    result: Arc<Mutex<Option<Result<crate::mod_profile_tx::ProfileActivationDiff, String>>>>,
    cancel: Arc<AtomicBool>,
    thread: thread::JoinHandle<()>,
}

impl MissingDependencyDownloadWorker {
    fn spawn(
        requirements: Vec<crate::mod_sync_auto::ExactModRequirement>,
        profile_root: std::path::PathBuf,
    ) -> Self {
        let progress = Arc::new(Mutex::new(crate::mod_sync_auto::ModSyncProgress::Resolving));
        let result = Arc::new(Mutex::new(None));
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_progress = Arc::clone(&progress);
        let worker_result = Arc::clone(&result);
        let worker_cancel = Arc::clone(&cancel);
        let thread = thread::spawn(move || {
            let outcome = crate::mod_sync_auto::sync_exact_mods(
                &requirements,
                &profile_root,
                &worker_progress,
                &worker_cancel,
            );
            if let Ok(mut slot) = worker_result.lock() {
                *slot = Some(outcome);
            }
        });
        Self {
            progress,
            result,
            cancel,
            thread,
        }
    }

    fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub(in crate::window) struct MissingDependencyConsentWorker {
    result: Arc<Mutex<Option<Result<crate::mod_sync_auto::MissingDependencyConsentPlan, String>>>>,
}

impl MissingDependencyConsentWorker {
    fn spawn(descriptors: Vec<crate::mod_sync_auto::MissingDependencyDescriptor>) -> Self {
        let result = Arc::new(Mutex::new(None));
        let worker_result = Arc::clone(&result);
        thread::spawn(move || {
            let plan = crate::mod_sync_auto::build_missing_dep_consent_plan(&descriptors);
            if let Ok(mut slot) = worker_result.lock() {
                *slot = Some(plan);
            }
        });
        Self { result }
    }
}

/// One Mod Manager row as the staging pass sees it.
pub(in crate::window) struct ModEntrySnapshot {
    mod_id: String,
    version: String,
    enabled: bool,
}

/// Everything the transactional Mod Manager apply needs, snapshotted so the
/// staging pass runs on the disk lane without a `&GpuApp`.
pub(in crate::window) struct ModProfileStageRequest {
    profile_root: std::path::PathBuf,
    mods_root: std::path::PathBuf,
    enabled_ids: Vec<String>,
    disabled_ids: Vec<String>,
    entries: Vec<ModEntrySnapshot>,
}

pub(in crate::window) fn normalized_mod_lookup_key(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

pub(in crate::window) fn is_mod_jar(path: &std::path::Path) -> bool {
    path.is_file()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
}

/// Resolve `mod_id` to a jar in the editable mods folder or the active
/// generation directory — two `read_dir` scans, so disk lane only.
pub(in crate::window) fn find_mod_jar_in_roots(
    mods_root: &std::path::Path,
    profile_root: &std::path::Path,
    mod_id: &str,
) -> Option<std::path::PathBuf> {
    let wanted = normalized_mod_lookup_key(mod_id);
    if wanted.is_empty() {
        return None;
    }
    let mut jars = Vec::new();
    if let Ok(read) = std::fs::read_dir(mods_root) {
        jars.extend(
            read.flatten()
                .map(|entry| entry.path())
                .filter(|path| is_mod_jar(path)),
        );
    }
    if let Some(active) = crate::mod_profile_tx::ModProfileStore::open(profile_root)
        .ok()
        .and_then(|store| store.active_generation_dir().ok().flatten())
    {
        if let Ok(read) = std::fs::read_dir(active) {
            jars.extend(
                read.flatten()
                    .map(|entry| entry.path())
                    .filter(|path| is_mod_jar(path)),
            );
        }
    }
    jars.sort();
    jars.truncate(512);
    let mut fallback = None;
    for jar in jars {
        let Some(stem) = jar.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let key = normalized_mod_lookup_key(stem);
        if key == wanted {
            return Some(jar);
        }
        if fallback.is_none() && (key.starts_with(&wanted) || wanted.starts_with(&key)) {
            fallback = Some(jar);
        }
    }
    fallback
}

/// Stage one user-edit generation from the snapshot: carry over the enabled
/// jars of the active generation, resolve re-enabled/bootstrap jars from the
/// editable mods folder, then publish. Disk lane only.
pub(in crate::window) fn stage_user_edit_generation(
    request: &ModProfileStageRequest,
) -> Result<crate::mod_profile_tx::ProfileActivationDiff, String> {
    let store = crate::mod_profile_tx::ModProfileStore::open(&request.profile_root)?;
    let mut staged = store.stage_generation(crate::mod_profile_tx::SOURCE_USER_EDIT)?;
    let mut entries = Vec::new();
    let disabled: std::collections::BTreeSet<&str> =
        request.disabled_ids.iter().map(String::as_str).collect();
    let mut present = std::collections::BTreeSet::new();
    if let Some(active_id) = store.active_generation_id()? {
        let active = store.manifest(&active_id)?;
        let active_dir = store.generations_root().join(active_id);
        for entry in active.mods {
            if disabled.contains(entry.mod_id.as_str()) {
                continue;
            }
            let source = active_dir.join(&entry.filename);
            let target = staged.generation_dir.join(&entry.filename);
            std::fs::copy(&source, &target)
                .map_err(|e| format!("copy {} into staged generation: {e}", source.display()))?;
            present.insert(entry.mod_id.clone());
            entries.push(entry);
        }
    }
    // Bootstrap mode (no prior transactional generation) and explicit
    // re-enable both resolve jars from the editable mods directory. A jar
    // that cannot be attributed to a requested mod is skipped fail-closed
    // rather than being smuggled into the signed manifest.
    let bootstrap_ids: Vec<String> = if entries.is_empty() {
        request
            .entries
            .iter()
            .filter(|entry| entry.enabled && !disabled.contains(entry.mod_id.as_str()))
            .map(|entry| entry.mod_id.clone())
            .collect()
    } else {
        request.enabled_ids.clone()
    };
    for mod_id in bootstrap_ids {
        if present.contains(&mod_id) || disabled.contains(mod_id.as_str()) {
            continue;
        }
        let Some(source) =
            find_mod_jar_in_roots(&request.mods_root, &request.profile_root, &mod_id)
        else {
            continue;
        };
        let Some(filename) = source.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        crate::mod_profile_tx::validate_member_filename(filename)?;
        let bytes =
            std::fs::read(&source).map_err(|e| format!("read {}: {e}", source.display()))?;
        if bytes.len() as u64 > crate::mod_profile_tx::MAX_JAR_BYTES {
            return Err(format!("{} exceeds the mod jar size cap", source.display()));
        }
        let target = staged.generation_dir.join(filename);
        std::fs::write(&target, &bytes).map_err(|e| format!("stage {}: {e}", target.display()))?;
        let version = request
            .entries
            .iter()
            .find(|entry| entry.mod_id == mod_id)
            .map(|entry| entry.version.clone())
            .unwrap_or_else(|| "unknown".into());
        present.insert(mod_id.clone());
        entries.push(crate::mod_profile_tx::GenerationModEntry {
            mod_id: mod_id.clone(),
            version,
            filename: filename.to_owned(),
            sha512: crate::mod_profile_tx::hash_bytes_sha512_hex(&bytes),
            sha256: Some(megu_core::crypto::sha256_hex(&bytes)),
            source_reason: crate::mod_profile_tx::SOURCE_USER_EDIT.into(),
            modrinth_project_id: None,
            modrinth_version_id: None,
            requested_by: vec![mod_id],
        });
    }
    if entries.is_empty() {
        return Err("mod profile edit would leave an empty/unresolved generation".into());
    }
    store.publish_staged_generation(
        &mut staged,
        crate::mod_profile_tx::SOURCE_USER_EDIT,
        entries,
    )
}

/// Read `pack.mcmeta` (`pack_format` + `description`) from a directory or `.zip`
/// resource pack. Disk lane only.
pub(in crate::window) fn read_pack_mcmeta_summary(path: &std::path::Path) -> (Option<u32>, Option<String>) {
    let raw = if path.is_dir() {
        std::fs::read_to_string(path.join("pack.mcmeta")).ok()
    } else if let Ok(index) =
        megu_core::zip_archive::LazyZipIndex::open_filtered(path, |name| name == "pack.mcmeta")
    {
        index
            .read_entry("pack.mcmeta", 64 * 1024)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
    } else {
        None
    };
    let Some(text) = raw else {
        return (None, None);
    };
    let Ok(json) = megu_core::json::parse_json(&text) else {
        return (None, None);
    };
    let Some(pack) = json.get("pack") else {
        return (None, None);
    };
    let pack_format = pack
        .get("pack_format")
        .and_then(megu_core::json::JsonValue::as_u64)
        .and_then(|n| u32::try_from(n).ok());
    let description = pack.get("description").and_then(|value| {
        if let Some(s) = value.as_str() {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        } else {
            value
                .get("text")
                .and_then(megu_core::json::JsonValue::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        }
    });
    (pack_format, description)
}

/// Entries the Resource Packs screen lists under `<gameDir>/resourcepacks/`:
/// every directory plus `.zip` archives with their `pack.mcmeta` summary. Disk
/// lane only.
pub(in crate::window) fn scan_resource_packs(
    root: &std::path::Path,
) -> Vec<megu_ui::resource_packs_screen::ResourcePackEntry> {
    use megu_ui::resource_packs_screen::{ResourcePackEntry, VANILLA_RESOURCE_PACK_FORMAT};
    let mut packs = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return packs;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if !(path.is_dir() || name.ends_with(".zip")) {
            continue;
        }
        let id = format!("file/{name}");
        let (pack_format, description) = read_pack_mcmeta_summary(&path);
        let compatible = pack_format.is_none_or(|fmt| fmt == VANILLA_RESOURCE_PACK_FORMAT);
        packs.push(ResourcePackEntry {
            id,
            title: name.strip_suffix(".zip").unwrap_or(&name).to_owned(),
            description: description.unwrap_or_else(|| "Custom resource pack".to_owned()),
            pack_format,
            compatible,
            required: false,
            fixed_position: false,
        });
    }
    packs
}

/// Entries the shader screen lists under `<gameDir>/shaderpacks/`: every
/// directory plus `.zip`/`.jar` files, titled by file stem and sorted
/// case-insensitively. Disk lane only.
pub(in crate::window) fn scan_shader_packs(
    root: &std::path::Path,
) -> Vec<megu_ui::shader_screen::ShaderPackScreenDefinition> {
    let mut packs = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return packs;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() && !path.is_dir() {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default();
        if path.is_file() && !matches!(extension.to_ascii_lowercase().as_str(), "zip" | "jar") {
            continue;
        }
        let id = path.to_string_lossy().into_owned();
        let title = path
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("Shader Pack")
            .to_owned();
        packs.push(megu_ui::shader_screen::ShaderPackScreenDefinition {
            id,
            title,
            ..Default::default()
        });
    }
    packs.sort_by_key(|pack| pack.title.to_lowercase());
    packs
}

/// Parse the simple `missing mods: id@version, ...` kick form used by
/// server-side dependency gates. Unknown prose stays on the ordinary
/// disconnect screen instead of being guessed into install requests.
pub(in crate::window) fn parse_missing_mod_disconnect(reason: &str) -> Option<Vec<crate::mod_sync_auto::ModRequirement>> {
    let lower = reason.to_ascii_lowercase();
    let marker = ["missing required mods:", "missing mods:", "mod mismatch:"]
        .iter()
        .find_map(|marker| lower.find(marker).map(|at| (at, marker.len())))?;
    let tail = reason.get(marker.0 + marker.1..)?;
    let tail = tail.split(['\n', '\r']).next().unwrap_or(tail);
    let mut requirements = Vec::new();
    for entry in tail.split([',', ';']) {
        let entry = entry
            .trim()
            .trim_matches(|c: char| matches!(c, '.' | ')' | ']' | '}' | '"' | '\''));
        let Some((mod_id, version)) = entry.split_once('@').or_else(|| entry.split_once('='))
        else {
            continue;
        };
        let mod_id = mod_id.trim();
        let version = version
            .trim()
            .trim_matches(|c: char| matches!(c, '.' | ')' | ']' | '}' | '"' | '\''));
        if mod_id.is_empty()
            || mod_id.len() > 128
            || version.is_empty()
            || version.len() > 128
            || !mod_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
            || !version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'+'))
        {
            continue;
        }
        let slug = mod_id
            .rsplit(':')
            .next()
            .filter(|slug| !slug.is_empty())
            .map(str::to_owned);
        requirements.push(crate::mod_sync_auto::ModRequirement {
            mod_id: mod_id.to_owned(),
            required_version: version.to_owned(),
            sha512: None,
            sha256: None,
            modrinth_slug: slug,
        });
        if requirements.len() >= crate::mod_sync_auto::MAX_MODS {
            break;
        }
    }
    (!requirements.is_empty()).then_some(requirements)
}

impl GpuApp {
    /// Install (or clear) the declarative mod-UI manifest composited on
    /// the `ModOverlay` layer. The widget kit audits it before drawing
    /// with the current viewport and scale.
    pub fn set_mod_ui_manifest(&mut self, manifest: Option<megu_core::ui_contract::ModUiManifest>) {
        if self.mod_ui_manifest != manifest {
            self.mod_ui_manifest = manifest;
            self.mod_overlay_layout = None;
        }
    }

    pub(in crate::window) fn mod_profile_root(&self) -> std::path::PathBuf {
        if let Some(server_mods) = self.session_paths.server_mods_dir.as_deref() {
            if server_mods
                .parent()
                .and_then(|generations| generations.parent())
                .is_some_and(|profile| {
                    profile.ends_with("server-mods") || profile.join("generations").exists()
                })
            {
                if let Some(profile) = server_mods.parent().and_then(|p| p.parent()) {
                    return profile.to_path_buf();
                }
            }
        }
        self.session_paths
            .game_dir
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("mod-profiles")
            .join("default")
    }

    pub(in crate::window) fn resourcepacks_root(&self) -> Option<std::path::PathBuf> {
        self.session_paths.resource_pack_dir.clone().or_else(|| {
            self.session_paths
                .game_dir
                .as_ref()
                .map(|dir| dir.join("resourcepacks"))
        })
    }

    pub(in crate::window) fn mods_root(&self) -> std::path::PathBuf {
        self.session_paths
            .game_dir
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("mods")
    }

    /// Apply generated `ja_jp` translations to the recipe/item catalog when
    /// the pack is enabled. The base JAR ingest supplies every other locale;
    /// this overlays only keys the generated pack actually owns.
    pub(in crate::window) fn apply_auto_translation_overlay(&mut self) -> usize {
        if self
            .ui
            .settings
            .locale
            .code()
            .replace('-', "_")
            .eq_ignore_ascii_case("ja_jp")
            || !self
                .resource_pack_selection
                .iter()
                .any(|pack| pack == crate::mod_translator::AUTO_TRANSLATION_PACK_DIR)
        {
            return 0;
        }
        let Some(root) = self.resourcepacks_root() else {
            return 0;
        };
        let Ok(entries) = crate::mod_translator::load_auto_translation_pack_ja_jp(&root) else {
            return 0;
        };
        let mut applied = 0usize;
        for item in &mut self.ui.recipe_browser.index.items {
            let path = item.id.split(':').nth(1).unwrap_or(item.id.as_str());
            let namespace = item.id.split(':').next().unwrap_or("minecraft");
            for kind in ["item", "block"] {
                let key = format!("{kind}.{namespace}.{path}");
                if let Some(value) = entries.get(&key) {
                    item.localized_names
                        .insert("ja_jp".to_owned(), value.clone());
                    applied += 1;
                    break;
                }
            }
        }
        applied
    }

    /// Queue the transactional Mod Manager apply. Generation staging, jar
    /// resolution and the publish all run on the disk lane; the diff, toast and
    /// in-process reload land in `apply_mod_profile_stage` when the report
    /// arrives, so a click never parks the frame on mod-sized file copies.
    pub(in crate::window) fn apply_mod_manager_changes(&mut self, enabled_ids: &[String], disabled_ids: &[String]) {
        self.prime_soft_reload_baseline();
        let request = ModProfileStageRequest {
            profile_root: self.mod_profile_root(),
            mods_root: self.mods_root(),
            enabled_ids: enabled_ids.to_vec(),
            disabled_ids: disabled_ids.to_vec(),
            entries: self
                .ui
                .mod_manager
                .entries
                .iter()
                .map(|entry| ModEntrySnapshot {
                    mod_id: entry.mod_id.clone(),
                    version: entry.version.clone(),
                    enabled: entry.enabled,
                })
                .collect(),
        };
        self.post_disk_job(DiskJob::StageModProfile(Box::new(request)));
    }

    /// Land a staged generation reported by the disk lane.
    pub(in crate::window) fn apply_mod_profile_stage(
        &mut self,
        result: Result<crate::mod_profile_tx::ProfileActivationDiff, String>,
    ) {
        match result {
            Ok(diff) => {
                if let Ok(store) =
                    crate::mod_profile_tx::ModProfileStore::open(self.mod_profile_root())
                {
                    if let Ok(Some(dir)) = store.active_generation_dir() {
                        self.session_paths.server_mods_dir = Some(dir.clone());
                        if let Some(live) = &mut self.live {
                            live.session_paths.server_mods_dir = Some(dir);
                        }
                    }
                }
                let line = profile_activation_diff_line(&diff, self.ui.lang());
                self.ui.push_toast(
                    megu_ui::qol_helpers::ToastKind::Success,
                    if self.ui.lang() == megu_ui::state::UiLang::Ja {
                        "Modプロファイルを適用"
                    } else {
                        "Mod profile applied"
                    },
                    &line,
                );
                self.soft_reload_in_process("mod profile apply");
                self.ui.mod_manager.acknowledge_soft_reload();
            }
            Err(err) => self.status_line(format!("Mod profile apply: {err}")),
        }
        // The installed set just changed: re-arm the mod-overlapping built-in
        // gates so a sort/drag/HUD built-in yields (or returns) immediately
        // instead of waiting for the next settings change.
        let settings = self.ui.settings.clone();
        self.arm_builtin_qol_gates(&settings);
    }

    pub(in crate::window) fn rollback_mod_profile(&mut self) {
        self.prime_soft_reload_baseline();
        let root = self.mod_profile_root();
        let result = crate::mod_profile_tx::ModProfileStore::open(&root)
            .and_then(|store| store.rollback_to_last_good_generation());
        match result {
            Ok(result) => {
                if let Ok(store) = crate::mod_profile_tx::ModProfileStore::open(&root) {
                    if let Ok(Some(dir)) = store.active_generation_dir() {
                        self.session_paths.server_mods_dir = Some(dir.clone());
                        if let Some(live) = &mut self.live {
                            live.session_paths.server_mods_dir = Some(dir);
                        }
                    }
                }
                let diff = profile_activation_diff_line(&result.diff, self.ui.lang());
                self.ui.push_toast(
                    megu_ui::qol_helpers::ToastKind::Success,
                    if self.ui.lang() == megu_ui::state::UiLang::Ja {
                        "正常プロファイルへ復元"
                    } else {
                        "Known-good profile restored"
                    },
                    &format!("{} ({})", diff, result.restored_generation_id),
                );
                self.soft_reload_in_process("mod profile rollback");
            }
            Err(err) => self.status_line(format!("Mod profile rollback: {err}")),
        }
    }

    fn missing_dependency_descriptors(
        &self,
        mod_id: &str,
        deps: &[String],
    ) -> Vec<crate::mod_sync_auto::MissingDependencyDescriptor> {
        deps.iter()
            .take(64)
            .map(|dep| crate::mod_sync_auto::MissingDependencyDescriptor {
                mod_id: dep.clone(),
                required_version_range: "*".into(),
                requesting_mods: vec![mod_id.to_owned()],
                loader: crate::mod_sync_auto::ModLoader::NeoForge,
                game_version: self.config.mc_version.clone(),
                side: crate::mod_sync_auto::ModSide::Client,
                project_id: None,
                version_id: None,
                modrinth_slug: None,
            })
            .collect()
    }

    pub(in crate::window) fn start_missing_dependency_resolution(&mut self, mod_id: &str, deps: &[String]) {
        if self.missing_dep_worker.is_some() {
            self.status_line("Missing dependency resolution is already running");
            return;
        }
        let descriptors = self.missing_dependency_descriptors(mod_id, deps);
        if descriptors.is_empty() {
            return;
        }
        self.missing_dep_worker = Some(MissingDependencyConsentWorker::spawn(descriptors));
        self.status_line("Resolving exact missing dependency candidates...");
    }

    fn present_missing_dependency_plan(
        &mut self,
        plan: crate::mod_sync_auto::MissingDependencyConsentPlan,
    ) {
        use megu_ui::mod_manager as ui;
        self.missing_dep_plan = Some(plan.clone());
        let rows = plan
            .candidates
            .iter()
            .map(|row| ui::MissingDependencyConsentRow {
                mod_id: row.mod_id.clone(),
                version_number: row.version_number.clone(),
                filename: row.filename.clone(),
                sha512: row.sha512.clone(),
                size_bytes: row.size_bytes,
                requesting_mods: row.requesting_mods.clone(),
            })
            .collect();
        let unsatisfied = plan
            .unsatisfied_dependencies
            .iter()
            .map(|row| ui::MissingDependencyUnsatisfiedRow {
                mod_id: row.mod_id.clone(),
                required_version_range: row.required_version_range.clone(),
                requesting_mods: row.requesting_mods.clone(),
                reason: row.reason.clone(),
            })
            .collect();
        self.ui
            .mod_manager
            .set_missing_dependency_consent(ui::MissingDependencyConsentUiState {
                rows,
                unsatisfied,
                isolated_mods_if_declined: plan.isolated_mods_if_declined.clone(),
                decision: None,
            });
    }

    fn current_missing_dependency_plan_candidates(
        &self,
    ) -> Vec<crate::mod_sync_auto::ExactModRequirement> {
        let Some(plan) = self.missing_dep_plan.as_ref() else {
            return Vec::new();
        };
        plan.candidates
            .iter()
            .map(|row| crate::mod_sync_auto::ExactModRequirement {
                mod_id: row.mod_id.clone(),
                required_version: row.version_number.clone(),
                sha512: Some(row.sha512.clone()),
                sha256: row.sha256.clone(),
                modrinth_slug: None,
                project_id: Some(row.project_id.clone()),
                version_id: Some(row.version_id.clone()),
                game_version: self.config.mc_version.clone(),
                loader: crate::mod_sync_auto::ModLoader::NeoForge,
                side: crate::mod_sync_auto::ModSide::Client,
                requested_by: row.requesting_mods.clone(),
            })
            .collect()
    }

    pub(in crate::window) fn resolve_missing_dependency_consent(
        &mut self,
        decision: megu_ui::mod_manager::MissingDependencyConsentDecision,
    ) {
        use megu_ui::mod_manager::MissingDependencyConsentDecision as Decision;
        match decision {
            Decision::ApproveAutoFetchAndSoftReload => {
                if let Some(worker) = &self.missing_dep_download_worker {
                    worker.cancel();
                    self.status_line(
                        "Dependency download is already running; cancellation requested",
                    );
                    return;
                }
                let reqs = self.current_missing_dependency_plan_candidates();
                if reqs.is_empty() {
                    self.status_line("No exact dependency candidates are available");
                    return;
                }
                self.missing_dep_download_worker = Some(MissingDependencyDownloadWorker::spawn(
                    reqs,
                    self.mod_profile_root(),
                ));
                self.status_line("Downloading approved missing dependencies...");
            }
            Decision::IsolateUnsatisfiedMods => {
                let isolated = self
                    .ui
                    .mod_manager
                    .missing_dependency_consent
                    .as_ref()
                    .map(|plan| plan.isolated_mods_if_declined.clone())
                    .unwrap_or_default();
                for entry in &mut self.ui.mod_manager.entries {
                    if isolated.iter().any(|id| id == &entry.mod_id) {
                        entry.enabled = false;
                    }
                }
                self.ui.mod_manager.clear_missing_dependency_consent();
                self.missing_dep_plan = None;
                self.ui.push_toast(
                    megu_ui::qol_helpers::ToastKind::Warning,
                    if self.ui.lang() == megu_ui::state::UiLang::Ja {
                        "未充足Modを隔離"
                    } else {
                        "Unsatisfied mods isolated"
                    },
                    &isolated.join(", "),
                );
                self.apply_mod_manager_changes(&[], &isolated);
            }
        }
    }

    fn plamo_cache_dir(&self) -> std::path::PathBuf {
        crate::mod_translator::default_translation_cache_dir()
    }

    fn plamo_preset(
        preset: megu_ui::mod_manager::PlamoTranslatePreset,
    ) -> crate::mod_translator::Plamo3Preset {
        use megu_ui::mod_manager::PlamoTranslatePreset as Ui;
        match preset {
            Ui::Lightweight08B => crate::mod_translator::Plamo3Preset::Lightweight08B,
            Ui::Standard2B => crate::mod_translator::Plamo3Preset::Standard2B,
            Ui::HighQuality8B => crate::mod_translator::Plamo3Preset::HighQuality8B,
        }
    }

    pub(in crate::window) fn refresh_plamo_panel_status(&mut self) {
        let preset = Self::plamo_preset(self.ui.mod_manager.plamo_panel.preset);
        let status = crate::mod_translator::detect_install_status(&self.plamo_cache_dir(), preset);
        let ui_status = match status.state() {
            crate::mod_translator::TranslatorInstallState::ModelNotInstalled => {
                megu_ui::mod_manager::PlamoTranslatorStatus::NotInstalled
            }
            crate::mod_translator::TranslatorInstallState::RuntimeMissing => {
                megu_ui::mod_manager::PlamoTranslatorStatus::RuntimeMissing
            }
            crate::mod_translator::TranslatorInstallState::Ready => {
                megu_ui::mod_manager::PlamoTranslatorStatus::Ready
            }
        };
        let pack_selected = self
            .resource_pack_selection
            .iter()
            .any(|pack| pack == crate::mod_translator::AUTO_TRANSLATION_PACK_DIR);
        let enabled = pack_selected || self.ui.settings.plamo_auto_translation_pack;
        self.ui.settings.plamo_auto_translation_pack = enabled;
        self.ui.mod_manager.set_plamo_status(
            ui_status,
            self.ui.mod_manager.plamo_panel.preset,
            enabled,
        );
        if self.plamo_worker.is_none() {
            self.ui.mod_manager.plamo_panel.busy = false;
        }
    }

    pub(in crate::window) fn start_plamo_work(&mut self, ui_preset: megu_ui::mod_manager::PlamoTranslatePreset) {
        if self.plamo_worker.is_some() {
            self.status_line("PLaMo translator work is already running");
            return;
        }
        let preset = Self::plamo_preset(ui_preset);
        let cache = self.plamo_cache_dir();
        let status = crate::mod_translator::detect_install_status(&cache, preset);
        let kind = match status.state() {
            crate::mod_translator::TranslatorInstallState::ModelNotInstalled => {
                PlamoWorkKind::Install
            }
            crate::mod_translator::TranslatorInstallState::Ready => PlamoWorkKind::Translate,
            crate::mod_translator::TranslatorInstallState::RuntimeMissing => {
                self.status_line(
                    "llama-server was not found; install it or set MEGU_LLAMA_SERVER_BIN",
                );
                return;
            }
        };
        let resourcepacks = self
            .resourcepacks_root()
            .unwrap_or_else(|| std::path::PathBuf::from("resourcepacks"));
        let mods = self.mods_root();
        self.plamo_worker = Some(PlamoWorker::spawn(kind, cache, mods, resourcepacks, preset));
        self.ui.mod_manager.plamo_panel.busy = true;
        self.ui.mod_manager.plamo_panel.progress_label = match kind {
            PlamoWorkKind::Install => "downloading model".into(),
            PlamoWorkKind::Translate => "starting local translation server".into(),
        };
    }

    pub(in crate::window) fn cancel_plamo_work(&mut self) {
        if let Some(worker) = &self.plamo_worker {
            worker.cancel();
            self.ui.mod_manager.plamo_panel.progress_label = "cancelling...".into();
        }
    }

    pub(in crate::window) fn toggle_auto_translation_pack(&mut self, enabled: bool) {
        self.prime_soft_reload_baseline();
        crate::mod_translator::set_auto_translation_pack_enabled(
            &mut self.resource_pack_selection,
            enabled,
        );
        if let Some(game_dir) = self.session_paths.game_dir.clone() {
            let merge = OptionsTxtMerge::ResourcePacks(self.resource_pack_selection.clone());
            self.persist_options_txt(&game_dir, merge, Some("Resource pack setting save"));
        }
        self.refresh_plamo_panel_status();
        self.soft_reload_in_process(if enabled {
            "auto translation pack enabled"
        } else {
            "auto translation pack disabled"
        });
    }

    pub(in crate::window) fn poll_missing_dependency_workers(&mut self) {
        let consent_result = self
            .missing_dep_worker
            .as_ref()
            .and_then(|worker| worker.result.lock().ok()?.clone());
        if let Some(result) = consent_result {
            self.missing_dep_worker = None;
            match result {
                Ok(plan) => {
                    let candidates = plan.candidates.len();
                    let unsatisfied = plan.unsatisfied_dependencies.len();
                    self.present_missing_dependency_plan(plan);
                    self.status_line(format!(
                        "Missing dependency plan ready: {candidates} candidates, {unsatisfied} unsatisfied"
                    ));
                }
                Err(err) => {
                    self.missing_dep_plan = None;
                    self.status_line(format!("Missing dependency resolution: {err}"));
                }
            }
        }

        if let Some(worker) = self.missing_dep_download_worker.as_ref() {
            if let Ok(progress) = worker.progress.lock() {
                if let crate::mod_sync_auto::ModSyncProgress::Downloading {
                    file_index,
                    total_files,
                    ..
                } = &*progress
                {
                    let label =
                        format!("Downloading approved dependencies {file_index}/{total_files}");
                    if self.ui.title_status.as_deref() != Some(label.as_str()) {
                        self.ui.title_status = Some(label);
                    }
                }
            }
        }
        let download_result = self
            .missing_dep_download_worker
            .as_ref()
            .and_then(|worker| worker.result.lock().ok()?.clone());
        if let Some(result) = download_result {
            if let Some(worker) = self.missing_dep_download_worker.take() {
                let _ = worker.thread.join();
            }
            match result {
                Ok(diff) => {
                    if let Ok(store) =
                        crate::mod_profile_tx::ModProfileStore::open(self.mod_profile_root())
                    {
                        if let Ok(Some(dir)) = store.active_generation_dir() {
                            self.session_paths.server_mods_dir = Some(dir.clone());
                            if let Some(live) = &mut self.live {
                                live.session_paths.server_mods_dir = Some(dir);
                            }
                        }
                    }
                    self.ui.mod_manager.clear_missing_dependency_consent();
                    self.missing_dep_plan = None;
                    self.ui.push_toast(
                        megu_ui::qol_helpers::ToastKind::Success,
                        if self.ui.lang() == megu_ui::state::UiLang::Ja {
                            "不足依存を取得"
                        } else {
                            "Dependencies fetched"
                        },
                        &profile_activation_diff_line(&diff, self.ui.lang()),
                    );
                    self.soft_reload_in_process("missing dependencies auto-fetch");
                }
                Err(err) => {
                    self.missing_dep_plan = None;
                    self.status_line(format!("Dependency auto-fetch: {err}"));
                }
            }
        }
    }

    pub(in crate::window) fn poll_plamo_worker(&mut self) {
        if let Some(worker) = self.plamo_worker.as_ref() {
            if let Ok(label) = worker.progress.lock() {
                if !label.is_empty() {
                    self.ui.mod_manager.plamo_panel.progress_label = label.clone();
                }
            }
        }
        let outcome = self
            .plamo_worker
            .as_ref()
            .and_then(|worker| worker.result.lock().ok()?.clone());
        let Some(outcome) = outcome else {
            return;
        };
        let Some(worker) = self.plamo_worker.take() else {
            return;
        };
        let kind = worker.kind;
        let _ = worker.thread.join();
        self.ui.mod_manager.plamo_panel.busy = false;
        self.ui.mod_manager.plamo_panel.progress_label.clear();
        match outcome {
            Ok(PlamoWorkOutcome::Installed) => {
                self.refresh_plamo_panel_status();
                self.ui.push_toast(
                    megu_ui::qol_helpers::ToastKind::Success,
                    if self.ui.lang() == megu_ui::state::UiLang::Ja {
                        "翻訳モデルをインストール"
                    } else {
                        "Translation model installed"
                    },
                    crate::mod_translator::PLAMO3_LICENSE_NAME,
                );
            }
            Ok(PlamoWorkOutcome::Translated(summary)) => {
                if !self
                    .resource_pack_selection
                    .iter()
                    .any(|pack| pack == crate::mod_translator::AUTO_TRANSLATION_PACK_DIR)
                {
                    crate::mod_translator::set_auto_translation_pack_enabled(
                        &mut self.resource_pack_selection,
                        true,
                    );
                    if let Some(game_dir) = self.session_paths.game_dir.clone() {
                        let merge =
                            OptionsTxtMerge::ResourcePacks(self.resource_pack_selection.clone());
                        self.persist_options_txt(&game_dir, merge, None);
                    }
                }
                self.refresh_plamo_panel_status();
                self.ui.push_toast(
                    megu_ui::qol_helpers::ToastKind::Success,
                    if self.ui.lang() == megu_ui::state::UiLang::Ja {
                        "Modを日本語化"
                    } else {
                        "Mods translated"
                    },
                    &format!(
                        "{} entries / {} namespaces",
                        summary.translated_entries, summary.translated_namespaces
                    ),
                );
                self.soft_reload_in_process("PLaMo translation");
            }
            Err(err) => {
                self.refresh_plamo_panel_status();
                self.status_line(match kind {
                    PlamoWorkKind::Install => format!("PLaMo model install: {err}"),
                    PlamoWorkKind::Translate => format!("PLaMo translation: {err}"),
                });
            }
        }
    }

    pub(in crate::window) fn poll_live_mod_sync_diff(&mut self) {
        let Some(diff) = self
            .live
            .as_ref()
            .and_then(|live| live.mod_sync_diff.as_ref())
        else {
            return;
        };
        if diff.matches() {
            return;
        }
        let fingerprint_text = format!(
            "{}|{}|{}|{}",
            diff.added
                .iter()
                .map(|entry| entry.file_name.as_str())
                .collect::<Vec<_>>()
                .join(","),
            diff.updated
                .iter()
                .map(|entry| entry.file_name.as_str())
                .collect::<Vec<_>>()
                .join(","),
            diff.removed.join(","),
            diff.unchanged.len()
        );
        let fp = megu_core::crypto::sha256_hex(fingerprint_text.as_bytes());
        let fp = u64::from_str_radix(&fp[..16], 16).unwrap_or(0);
        if self.last_mod_sync_root_fp == Some(fp) {
            return;
        }
        self.last_mod_sync_root_fp = Some(fp);
        let body = format!(
            "+{} mods / ~{} updates / -{} local mods",
            diff.added.len(),
            diff.updated.len(),
            diff.removed.len()
        );
        self.ui.push_toast(
            megu_ui::qol_helpers::ToastKind::Warning,
            if self.ui.lang() == megu_ui::state::UiLang::Ja {
                "サーバーMod構成が不一致"
            } else {
                "Server mod profile mismatch"
            },
            &body,
        );
        self.status_line(format!("Server mod sync mismatch: {body}"));
    }

    /// Locale changes are immediate: vanilla language tables, the generated
    /// `megu_auto_ja_jp` overlay and live mod display names all reload with
    /// no restart and no window recreation.
    pub(in crate::window) fn reload_locale_assets_if_changed(&mut self) {
        let locale = self.ui.active_locale_code().to_owned();
        if locale == self.active_ui_locale {
            return;
        }
        self.active_ui_locale = locale.clone();
        self.ui_translations_locale = None;
        self.refresh_vanilla_locales_and_translations();
        self.refresh_subtitle_translations();
        self.invalidate_vanilla_runtime_assets();
        self.load_gui_sprite_atlas();
        let _ = crate::recipe_ingest::ingest_lang_into_ui(
            &self.session_paths,
            &mut self.ui.recipe_browser,
        );
        self.apply_auto_translation_overlay();
        self.lang_ingested_locale = self.ui.recipe_browser.active_locale.clone();
        if let Some(live) = &mut self.live {
            live.set_ui_locale("und");
            live.set_ui_locale(&locale);
            self.live_ui_locale = Some(self.ui.settings.locale);
        }
    }

    pub(in crate::window) fn resource_packs_dir(&self) -> std::path::PathBuf {
        if let Some(dir) = self.session_paths.resource_pack_dir.clone() {
            return dir;
        }
        self.session_paths
            .game_dir
            .as_deref()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join("resourcepacks")
    }

    pub(in crate::window) fn refresh_resource_packs_screen(&mut self) {
        // Populate built-in packs immediately so the screen is never blank,
        // then scan `<gameDir>/resourcepacks/` asynchronously on the disk lane.
        self.apply_resource_pack_scan(Vec::new());
        let root = self.resource_packs_dir();
        self.post_disk_job(DiskJob::ScanResourcePacks { root });
    }

    pub(in crate::window) fn apply_resource_pack_scan(
        &mut self,
        disk_packs: Vec<megu_ui::resource_packs_screen::ResourcePackEntry>,
    ) {
        use megu_ui::resource_packs_screen::{ResourcePackEntry, VANILLA_RESOURCE_PACK_FORMAT};
        let mut by_id: std::collections::BTreeMap<String, ResourcePackEntry> =
            std::collections::BTreeMap::new();
        by_id.insert(
            "vanilla".to_owned(),
            ResourcePackEntry {
                id: "vanilla".to_owned(),
                title: "Default".to_owned(),
                description: "The default look and feel of Minecraft".to_owned(),
                pack_format: Some(VANILLA_RESOURCE_PACK_FORMAT),
                compatible: true,
                required: true,
                fixed_position: true,
            },
        );
        for (id, display_name, _path) in self.official_builtin_resource_packs() {
            let key = format!("minecraft:{id}");
            by_id.insert(
                key.clone(),
                ResourcePackEntry {
                    id: key,
                    title: display_name,
                    description: "Built-in Minecraft resource pack".to_owned(),
                    pack_format: Some(VANILLA_RESOURCE_PACK_FORMAT),
                    compatible: true,
                    required: false,
                    fixed_position: false,
                },
            );
        }
        for entry in disk_packs {
            by_id.entry(entry.id.clone()).or_insert(entry);
        }
        let mut selected = Vec::new();
        let mut seen = std::collections::HashSet::new();
        // Vanilla stores selected packs lowest-to-highest priority in options.txt;
        // the PackSelectionScreen lists highest priority at the top.
        for raw_id in self.resource_pack_selection.iter().rev() {
            let key = if raw_id == "vanilla" || by_id.contains_key(raw_id) {
                raw_id.clone()
            } else if by_id.contains_key(&format!("file/{raw_id}")) {
                format!("file/{raw_id}")
            } else {
                raw_id.clone()
            };
            if seen.insert(key.clone()) {
                if let Some(entry) = by_id.remove(&key) {
                    selected.push(entry);
                }
            }
        }
        if !seen.contains("vanilla") {
            if let Some(vanilla) = by_id.remove("vanilla") {
                selected.push(vanilla);
            }
        }
        let mut available: Vec<ResourcePackEntry> = by_id.into_values().collect();
        available.sort_by_key(|a| a.title.to_lowercase());
        self.ui.resource_packs.available = available;
        self.ui.resource_packs.selected = selected;
        self.ui.resource_packs.scroll_available = 0;
        self.ui.resource_packs.scroll_selected = 0;
        self.ui.resource_packs.mark_clean();
    }

    pub(in crate::window) fn apply_resource_pack_selection(&mut self, screen_order_ids: &[String]) {
        self.prime_soft_reload_baseline();
        // PackSelectionScreen emits top-to-bottom (highest priority first);
        // options.txt stores lowest-to-highest (vanilla first).
        let mut next: Vec<String> = screen_order_ids.iter().rev().cloned().collect();
        if !next.iter().any(|id| id == "vanilla") {
            next.insert(0, "vanilla".to_owned());
        }
        self.resource_pack_selection = next;
        if let Some(game_dir) = self.session_paths.game_dir.clone() {
            let merge = OptionsTxtMerge::ResourcePacks(self.resource_pack_selection.clone());
            self.persist_options_txt(&game_dir, merge, Some("Resource pack selection save"));
        }
        self.soft_reload_in_process("resource packs updated");
    }

    pub(in crate::window) fn open_shader_options(&mut self) {
        // Pack discovery is a directory scan: the screen opens now and fills
        // from the lane report in `apply_shader_pack_scan`, keeping any list it
        // was already showing until the fresh snapshot lands.
        let root = self
            .session_paths
            .game_dir
            .as_deref()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join("shaderpacks");
        self.post_disk_job(DiskJob::ScanShaderPacks { root });
        self.shader_options_open = true;
        self.clear_gameplay_controls();
        self.set_cursor_grab(false);
    }

    /// Fill the shader screen from a completed pack scan, restoring the
    /// persisted selection like the inline scan did.
    pub(in crate::window) fn apply_shader_pack_scan(
        &mut self,
        packs: Vec<megu_ui::shader_screen::ShaderPackScreenDefinition>,
    ) {
        self.ui.shader_packs = megu_ui::shader_screen::ShaderPackScreenState::new(packs);
        if let Some(selected) = self.persisted_settings.shader_pack.as_deref() {
            if let Some(index) = self
                .ui
                .shader_packs
                .packs
                .iter()
                .position(|pack| pack.id == selected || pack.title == selected)
            {
                self.ui.shader_packs.selected_pack = Some(index);
            }
        }
    }

    pub(in crate::window) fn apply_shader_screen_selection(
        &mut self,
        selection: megu_ui::shader_screen::ShaderPackSelection,
    ) {
        self.persisted_settings.shader_pack = Some(selection.pack_id.clone());
        self.persisted_settings.shader_profile = selection.profile;
        self.settings_save_guard.mark_dirty();
        if let Some(active) = &mut self.active {
            active
                .renderer
                .load_shaderpack(std::path::Path::new(&selection.pack_id));
            self.active_shaderpack_path = Some(selection.pack_id);
        }
        if let Err(err) = self
            .settings_save_guard
            .flush_if_dirty(&self.persisted_settings, &self.settings_path)
        {
            self.status_line(format!("Shader options save: {err}"));
        }
    }

    /// Enter the mismatch flow when a caller has a structured server mod manifest.
    pub fn open_mod_sync_prompt(
        &mut self,
        server_address: String,
        required: &[crate::mod_sync_auto::ModRequirement],
        installed: &std::collections::BTreeMap<String, String>,
    ) {
        self.clear_gameplay_controls();
        self.set_cursor_grab(false);
        self.last_server_address = Some(server_address.clone());
        let mismatches = crate::mod_sync_auto::compute_missing_mods(required, installed);
        let rows = mismatches
            .into_iter()
            .filter_map(|entry| {
                let requirement = required
                    .iter()
                    .find(|requirement| requirement.mod_id == entry.mod_id)?;
                let installed_version = match entry.kind {
                    crate::mod_sync_auto::ModMismatchKind::Missing => None,
                    crate::mod_sync_auto::ModMismatchKind::VersionMismatch {
                        installed, ..
                    } => Some(installed),
                };
                Some(megu_ui::state::ModSyncPromptRow {
                    mod_id: entry.mod_id,
                    required_version: requirement.required_version.clone(),
                    installed_version,
                    sha512: requirement.sha512.clone(),
                    sha256: requirement.sha256.clone(),
                    modrinth_slug: requirement.modrinth_slug.clone(),
                })
            })
            .collect();
        self.ui
            .open_mod_sync_prompt(megu_ui::state::ModSyncPromptState {
                server_address,
                rows,
                progress_label: "Waiting for confirmation".into(),
                progress_percent: None,
            });
    }

    pub(in crate::window) fn start_mod_sync_download(&mut self) {
        if self.mod_sync_worker.is_some() {
            return;
        }
        if megu_ui::state::parse_server_address(&self.ui.mod_sync_prompt.server_address).is_none() {
            self.ui.mod_sync_prompt.progress_label = "Invalid server address".into();
            return;
        }
        let requirements = self
            .ui
            .mod_sync_prompt
            .rows
            .iter()
            .map(|row| crate::mod_sync_auto::ModRequirement {
                mod_id: row.mod_id.clone(),
                required_version: row.required_version.clone(),
                sha512: row.sha512.clone(),
                sha256: row.sha256.clone(),
                modrinth_slug: row.modrinth_slug.clone(),
            })
            .collect();
        let game_dir = self
            .session_paths
            .game_dir
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let server_key = self.ui.mod_sync_prompt.server_address.clone();
        self.mod_sync_generation = self.mod_sync_generation.wrapping_add(1);
        self.mod_sync_worker = Some(crate::mod_sync_auto::spawn_modrinth_mod_sync(
            requirements,
            game_dir,
            server_key,
        ));
        self.ui.mod_sync_prompt.progress_label = "Resolving mods on Modrinth...".into();
        self.ui.mod_sync_prompt.progress_percent = None;
    }

    pub(in crate::window) fn poll_mod_sync_worker(&mut self) {
        use crate::mod_sync_auto::ModSyncProgress as P;
        let Some(progress) = self
            .mod_sync_worker
            .as_ref()
            .map(|worker| worker.task.progress())
        else {
            return;
        };
        match progress {
            P::Resolving => {
                self.ui.mod_sync_prompt.progress_label = "Resolving mods on Modrinth...".into();
                self.ui.mod_sync_prompt.progress_percent = None;
            }
            P::Downloading {
                mod_id,
                file_index,
                total_files,
                downloaded_bytes,
                total_bytes,
            } => {
                self.ui.mod_sync_prompt.progress_label = format!(
                    "Downloading {mod_id} ({file_index}/{total_files}) - {downloaded_bytes} bytes"
                );
                self.ui.mod_sync_prompt.progress_percent = total_bytes
                    .filter(|size| *size > 0)
                    .map(|size| ((downloaded_bytes.saturating_mul(100) / size).min(100)) as u8);
            }
            P::Verifying { mod_id } => {
                self.ui.mod_sync_prompt.progress_label = format!("Verifying {mod_id}...");
                self.ui.mod_sync_prompt.progress_percent = None;
            }
            P::Failed(reason) => {
                self.mod_sync_worker = None;
                self.ui.mod_sync_prompt.progress_label = reason;
                self.ui.mod_sync_prompt.progress_percent = None;
            }
            P::Ready {
                mods_dir,
                downloaded_files,
            } => {
                self.mod_sync_worker = None;
                self.session_paths.server_mods_dir = Some(mods_dir);
                let endpoint =
                    megu_ui::state::parse_server_address(&self.ui.mod_sync_prompt.server_address);
                self.ui.mod_sync_prompt.progress_label =
                    format!("Verified {downloaded_files} mods; reconnecting...");
                if let Some((host, port)) = endpoint {
                    self.connect_to(host, port);
                } else {
                    self.ui.mod_sync_prompt.progress_label = "Invalid server address".into();
                }
            }
        }
    }

    /// Open the runtime (modded) container screen described by an incoming
    /// `megu:mod_menu_open_v1` (`DMO1`) frame.
    ///
    /// Vanilla owner: `ClientboundOpenScreenPacket` selects a
    /// `BuiltInRegistries.MENU` row; a mod `MenuType` has no such id on this
    /// client, so the server sends the menu's own descriptor once. Megu owner:
    /// this handler, which decodes it with
    /// [`megu_ui::gui_bridge::decode_dynamic_menu_open`], builds the screen
    /// with [`ContainerScreenState::from_dynamic_schema`] (through
    /// [`megu_ui::gui_bridge::DynamicMenuOpen::to_screen`], the wrapper that
    /// owns the schema projection), and reports a declared panel texture the
    /// GUI sprite atlas does not carry instead of silently substituting
    /// vector chrome.
    ///
    /// A malformed frame is refused whole (the decoder is fail-closed) and
    /// reported on the status line: it never half-opens a screen.
    pub(in crate::window) fn apply_mod_menu_frames(&mut self) {
        let frames = match self.live.as_mut() {
            Some(live) => live.drain_mod_menu_frames(),
            None => return,
        };
        for payload in frames {
            let open = match megu_ui::gui_bridge::decode_dynamic_menu_open(&payload) {
                Ok(open) => open,
                Err(err) => {
                    self.status_line(format!("Dynamic menu open rejected: {err:?}"));
                    continue;
                }
            };
            let menu_id = open.menu_id.clone();
            let window_id = open.window_id;
            // A server-opened window always replaces the local inventory
            // surface, exactly like `open_screen`.
            self.own_inventory_open = false;
            self.set_cursor_grab(false);
            let screen = open.to_screen();
            if let Some(unresolved) = screen.unresolved_panel_texture(&self.gui_sprite_atlas) {
                self.status_line(format!(
                    "Dynamic menu {menu_id}: panel texture {unresolved:?} is not in the GUI sprite atlas"
                ));
            }
            self.container_screen = Some(screen);
            self.dynamic_menu_bar_fills.clear();
            self.dynamic_menu_needs_content = true;
            self.dynamic_menu_open = Some(open);
            eprintln!(
                "megu-client-gpu: runtime menu {menu_id} opened (window {window_id})"
            );
        }
    }
}
