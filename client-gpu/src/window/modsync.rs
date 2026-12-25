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

/// Byte cap for one pack's `pack.png`: vanilla ships it at 128×128, so 16 MiB
/// is far above any real icon and still bounded.
const MAX_PACK_ICON_BYTES: usize = 16 * 1024 * 1024;

/// Raw `pack.png` bytes of a directory or `.zip` resource pack, `None` when the
/// pack ships no icon. An icon that exists but cannot be read is reported
/// rather than silently treated as absent. Disk lane only.
fn pack_icon_bytes(path: &std::path::Path) -> Option<Vec<u8>> {
    if path.is_dir() {
        return match std::fs::read(path.join("pack.png")) {
            Ok(bytes) => Some(bytes),
            Err(err) => {
                // A pack with no `pack.png` is vanilla-legal (`unknown_pack`
                // icon); an unreadable one is not silent.
                if err.kind() != std::io::ErrorKind::NotFound {
                    eprintln!(
                        "[client-gpu] resource pack {}: pack.png unreadable: {err}",
                        path.display()
                    );
                }
                None
            }
        };
    }
    let index = megu_core::zip_archive::LazyZipIndex::open_filtered(path, |name| name == "pack.png")
        .ok()?;
    if !index.entries().iter().any(|entry| entry.name == "pack.png") {
        return None;
    }
    match index.read_entry("pack.png", MAX_PACK_ICON_BYTES) {
        Ok(bytes) => Some(bytes),
        Err(err) => {
            eprintln!(
                "[client-gpu] resource pack {}: pack.png unreadable: {err}",
                path.display()
            );
            None
        }
    }
}

/// Decode one pack's `pack.png` icon as `(width, height, RGBA8)`. Disk lane
/// only; the host packs it into the GUI sprite atlas as `pack_icon/<pack id>`.
pub(in crate::window) fn read_pack_icon(
    path: &std::path::Path,
) -> Option<(u32, u32, Vec<u8>)> {
    let bytes = pack_icon_bytes(path)?;
    match crate::vanilla_jar::decode_asset_png(&bytes) {
        Ok((width, height, rgba)) => Some((width, height, rgba)),
        Err(err) => {
            eprintln!(
                "[client-gpu] resource pack {}: pack.png rejected: {err}",
                path.display()
            );
            None
        }
    }
}

/// Entries the Resource Packs screen lists under `<gameDir>/resourcepacks/`:
/// every directory plus `.zip` archives with their `pack.mcmeta` summary and
/// their own `pack.png` icon. Disk lane only.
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
            icon_sprite_key: None,
            icon_image: read_pack_icon(&path),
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
        let mut pending = Vec::with_capacity(
            diff.added.len() + diff.updated.len() + diff.removed.len(),
        );
        for entry in &diff.added {
            pending.push(megu_ui::state::ModSyncEntry::added(
                &entry.file_name,
                &entry.sha256_hex,
            ));
        }
        for entry in &diff.updated {
            pending.push(megu_ui::state::ModSyncEntry {
                name: entry.file_name.clone(),
                sha256_hex: entry.sha256_hex.clone(),
                change: megu_ui::state::ModSyncChange::Updated,
            });
        }
        for name in &diff.removed {
            pending.push(megu_ui::state::ModSyncEntry {
                name: name.clone(),
                sha256_hex: String::new(),
                change: megu_ui::state::ModSyncChange::Removed,
            });
        }
        let body = format!(
            "+{} mods / ~{} updates / -{} local mods",
            diff.added.len(),
            diff.updated.len(),
            diff.removed.len()
        );
        self.ui.pending_mod_sync = pending;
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
        if self.ui.screen == Screen::InGameHud && !self.ui.pending_mod_sync.is_empty() {
            self.transition_to_ui_screen(Screen::ModSyncConsent);
        }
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
        // Built-in packs are localized from the loaded jar's own language table
        // (`resourcePack.vanilla.name`, …) instead of Megu's English literals;
        // their descriptions come from the pack's own `pack.mcmeta`, which is
        // what `Pack.getDescription()` reads.
        by_id.insert(
            "vanilla".to_owned(),
            ResourcePackEntry {
                id: "vanilla".to_owned(),
                title: self.localized_vanilla_key("resourcePack.vanilla.name", "Default"),
                description: self.localized_vanilla_key(
                    "resourcePack.vanilla.description",
                    "The default look and feel of Minecraft",
                ),
                pack_format: Some(VANILLA_RESOURCE_PACK_FORMAT),
                compatible: true,
                required: true,
                fixed_position: true,
                icon_sprite_key: None,
                icon_image: None,
            },
        );
        for (id, display_name, path) in self.official_builtin_resource_packs() {
            let key = format!("minecraft:{id}");
            let bare = id.strip_prefix("minecraft:").unwrap_or(&id).to_owned();
            // The declared format of a built-in pack is this version's by
            // construction, so only its own description is taken from the pack
            // (`Pack.getDescription()` reads `pack.mcmeta`).
            let (_, description) = read_pack_mcmeta_summary(&path);
            by_id.insert(
                key.clone(),
                ResourcePackEntry {
                    id: key,
                    title: self
                        .localized_vanilla_key(&format!("resourcePack.{bare}.name"), &display_name),
                    description: description
                        .unwrap_or_else(|| "Built-in Minecraft resource pack".to_owned()),
                    pack_format: Some(VANILLA_RESOURCE_PACK_FORMAT),
                    compatible: true,
                    required: false,
                    fixed_position: false,
                    icon_sprite_key: None,
                    icon_image: read_pack_icon(&path),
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
        self.pack_resource_pack_icons();
    }

    /// Vanilla language-table lookup with an explicit fallback, for the strings
    /// a screen prints from jar locale keys.
    fn localized_vanilla_key(&self, key: &str, fallback: &str) -> String {
        self.vanilla_runtime_assets
            .as_ref()
            .and_then(|assets| assets.i18n.language.translate(key))
            .map(str::to_owned)
            .unwrap_or_else(|| fallback.to_owned())
    }

    /// Pack every listed pack's own `pack.png` into the GUI sprite atlas as
    /// `pack_icon/<pack id>`, and bind
    /// [`icon_sprite_key`](megu_ui::resource_packs_screen::ResourcePackEntry::icon_sprite_key)
    /// where that succeeded.
    ///
    /// `TransferableSelectionList` paints the pack's real icon, so the cell can
    /// never be a blank grey square: a pack whose icon did not decode keeps
    /// `misc/unknown_pack` (the `None` key the screen falls back on). The atlas
    /// grows by one 32 px strip per batch of newly seen icons — a scan that
    /// adds nothing leaves the atlas, the GPU upload and the bindings alone.
    fn pack_resource_pack_icons(&mut self) {
        let Some(base) = self
            .vanilla_runtime_assets
            .as_ref()
            .map(|assets| assets.gui_textures.clone())
        else {
            return;
        };
        let bound = installed_named_bindings(&base);
        let mut icons: Vec<(String, crate::title_branding::RgbaImage)> = Vec::new();
        for entry in self
            .ui
            .resource_packs
            .available
            .iter()
            .chain(self.ui.resource_packs.selected.iter())
        {
            if bound.contains_key(&pack_icon_key(&entry.id)) {
                continue;
            }
            if icons.iter().any(|(id, _)| *id == entry.id) {
                continue;
            }
            let Some((width, height, rgba)) = entry.icon_image.as_ref() else {
                continue;
            };
            icons.push((
                entry.id.clone(),
                crate::title_branding::RgbaImage {
                    width: *width,
                    height: *height,
                    rgba: rgba.clone(),
                },
            ));
        }
        let mut packed = base;
        let mut grew = false;
        if !icons.is_empty() {
            let Some(grown) = pack_pack_icons(&packed, &icons) else {
                return;
            };
            packed = grown;
            grew = true;
            let mut atlas = packed.to_gui_sprite_atlas();
            super::assets::install_logical_gui_sprite_bindings(&mut atlas, &packed);
            if let Some(active) = self.active.as_mut() {
                active.renderer.upload_gui_sprite_atlas(&atlas);
            }
            self.gui_sprite_atlas = atlas;
            // The face strip and the cached draw list were built against the
            // previous bindings; both repack on the next frame.
            self.tab_faces_key = None;
            self.screen_ui_dirty_key = None;
        }
        // Bind the icon key of every listed pack, then report the required
        // sprite families the loaded jar could not supply — the boot
        // "zero silent grey fallback" gate.
        let bindings = installed_named_bindings(&packed);
        let report = boot_sprite_self_check(&packed);
        if grew {
            if let Some(runtime) = self.vanilla_runtime_assets.as_mut() {
                runtime.gui_textures = packed;
            }
        }
        for entry in self
            .ui
            .resource_packs
            .available
            .iter_mut()
            .chain(self.ui.resource_packs.selected.iter_mut())
        {
            let key = pack_icon_key(&entry.id);
            entry.icon_sprite_key = bindings.contains_key(&key).then_some(key);
        }
        if !report.is_ok() {
            // Report once per distinct gap set: `status_line` also mirrors the
            // message into the title status and the debug log, so a repeated
            // scan must not spam either.
            let message = format!(
                "Vanilla GUI sprites missing from the client jar: {}",
                report.missing.join(", ")
            );
            if self.ui.title_status.as_deref() != Some(message.as_str()) {
                self.status_line(message);
            }
        }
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

// ---------------------------------------------------------------------------
// Resource pack icons in the GUI sprite atlas
// ---------------------------------------------------------------------------

/// Named sprite id one listed pack's icon binds under (`pack_icon/<pack id>`).
fn pack_icon_key(pack_id: &str) -> String {
    format!(
        "{}{pack_id}",
        crate::vanilla_gui_sprites::PACK_ICON_KEY_PREFIX
    )
}

/// Bind one 32×32 pack icon per `(pack_id, image)` pair as `pack_icon/<pack_id>`.
///
/// `PackSelectionScreen` paints every listed pack's own `pack.png` in its 32 px
/// icon cell, so the icons have to live in the same GUI sprite atlas the rows
/// sample. The atlas grows downwards — exactly like
/// [`pack_player_faces`](super::assets::pack_player_faces)'s face strip — and
/// every existing placement keeps its *pixel* rectangle: its normalized UVs are
/// rescaled to the new height instead of being reinterpreted against a taller
/// image, which would shift every widget sprite.
///
/// `None` when nothing could be packed, so the caller keeps the atlas it already
/// had rather than shipping a half-written one. A pack whose icon does not
/// decode keeps [`UNKNOWN_PACK_SPRITE_KEY`] instead.
fn pack_pack_icons(
    base: &crate::vanilla_gui_sprites::VanillaGuiTextureAtlas,
    icons: &[(String, crate::title_branding::RgbaImage)],
) -> Option<crate::vanilla_gui_sprites::VanillaGuiTextureAtlas> {
    use crate::vanilla_gui_sprites::{SpriteAtlasEntry, PACK_ICON_PX};
    if icons.is_empty() || base.width == 0 || base.height == 0 {
        return None;
    }
    if base.rgba.len() != base.width as usize * base.height as usize * 4 {
        return None;
    }
    let per_row = (base.width / PACK_ICON_PX) as usize;
    if per_row == 0 {
        return None;
    }
    let strip_rows = icons.len().div_ceil(per_row) as u32;
    let new_h = base
        .height
        .checked_add(strip_rows.checked_mul(PACK_ICON_PX)?)?;
    if new_h > crate::vanilla_jar::MAX_VISUAL_ATLAS_DIM {
        return None;
    }
    let mut rgba = vec![0u8; base.width as usize * new_h as usize * 4];
    rgba[..base.rgba.len()].copy_from_slice(&base.rgba);

    let scale_v = base.height as f32 / new_h as f32;
    let rescale = |entry: &SpriteAtlasEntry| SpriteAtlasEntry {
        uv_min: [entry.uv_min[0], entry.uv_min[1] * scale_v],
        uv_max: [entry.uv_max[0], entry.uv_max[1] * scale_v],
        ..*entry
    };
    let mut grown = base.clone();
    grown.height = new_h;
    grown.entries = base
        .entries
        .iter()
        .map(|(id, entry)| (*id, rescale(entry)))
        .collect();
    grown.named_entries = base
        .named_entries
        .iter()
        .map(|(name, entry)| (name.clone(), rescale(entry)))
        .collect();

    let uv = |x: u32, y: u32| [x as f32 / base.width as f32, y as f32 / new_h as f32];
    let mut packed = 0usize;
    for (index, (pack_id, icon)) in icons.iter().enumerate() {
        // An icon that cannot be resampled keeps the unknown-pack fallback
        // rather than aborting the whole strip.
        let Some(cell) = downscale_rgba_box(icon, PACK_ICON_PX) else {
            continue;
        };
        let col = (index % per_row) as u32;
        let row = (index / per_row) as u32;
        let x = col * PACK_ICON_PX;
        let y = base.height + row * PACK_ICON_PX;
        let row_bytes = PACK_ICON_PX as usize * 4;
        for (cell_row, source_row) in cell.chunks_exact(row_bytes).enumerate() {
            let start = (((y + cell_row as u32) * base.width + x) * 4) as usize;
            rgba.get_mut(start..start + row_bytes)?
                .copy_from_slice(source_row);
        }
        grown.named_entries.push((
            pack_icon_key(pack_id),
            SpriteAtlasEntry {
                uv_min: uv(x, y),
                uv_max: uv(x + PACK_ICON_PX, y + PACK_ICON_PX),
                width: PACK_ICON_PX,
                height: PACK_ICON_PX,
                nine_slice_border: None,
            },
        ));
        packed += 1;
    }
    if packed == 0 {
        return None;
    }
    grown.rgba = rgba;
    Some(grown)
}

/// Box-filter `image` down to a `size`×`size` RGBA8 square.
///
/// Pack icons are authored at 64/128/256 px and painted at 32, so a nearest
/// neighbour sample would alias the title lettering vanilla packs draw; every
/// destination texel averages the source block it covers instead. An image at or
/// below `size` collapses to a source block of one texel — the exact pixel copy
/// vanilla's own `blit(..., 32, 32)` produces before the GPU magnifies.
fn downscale_rgba_box(image: &crate::title_branding::RgbaImage, size: u32) -> Option<Vec<u8>> {
    if size == 0 || image.width == 0 || image.height == 0 {
        return None;
    }
    if image.rgba.len() != image.width as usize * image.height as usize * 4 {
        return None;
    }
    let mut out = vec![0u8; size as usize * size as usize * 4];
    for cell_y in 0..size {
        let y0 = cell_y * image.height / size;
        let y1 = ((cell_y + 1) * image.height)
            .div_ceil(size)
            .min(image.height)
            .max(y0 + 1);
        for cell_x in 0..size {
            let x0 = cell_x * image.width / size;
            let x1 = ((cell_x + 1) * image.width)
                .div_ceil(size)
                .min(image.width)
                .max(x0 + 1);
            let mut acc = [0u32; 4];
            let mut count = 0u32;
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let at = ((sy * image.width + sx) * 4) as usize;
                    for (channel, sum) in acc.iter_mut().enumerate() {
                        *sum += u32::from(image.rgba[at + channel]);
                    }
                    count += 1;
                }
            }
            if count == 0 {
                continue;
            }
            let dst = ((cell_y * size + cell_x) * 4) as usize;
            for (channel, sum) in acc.iter().enumerate() {
                out[dst + channel] = (sum / count) as u8;
            }
        }
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// Vanilla GUI sprite boot self-check
// ---------------------------------------------------------------------------

/// Required-sprite gaps found by [`boot_sprite_self_check`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::window) struct GuiSpriteBootReport {
    /// Sprite ids painters ask for that the atlas cannot supply, in vanilla
    /// catalog order. Empty means every required family resolved from real
    /// pixels.
    pub(in crate::window) missing: Vec<String>,
}

impl GuiSpriteBootReport {
    /// `true` when the atlas supplies every required sprite.
    pub(in crate::window) fn is_ok(&self) -> bool {
        self.missing.is_empty()
    }
}

/// `container/inventory.png` → `container/inventory`: the id a packed GUI
/// texture is installed under (the path below `textures/gui/` without `.png`,
/// and without the `sprites/` prefix the `blitSprite` tree carries).
fn installed_sprite_id(path: &str) -> String {
    let relative = path.strip_suffix(".png").unwrap_or(path);
    relative
        .strip_prefix("sprites/")
        .unwrap_or(relative)
        .to_owned()
}

/// Every sprite id the atlas must supply before the window paints vanilla GUI
/// chrome, as the ids painters ask for.
///
/// `GuiGraphics.blitSprite` paints nothing for an unresolvable id and `blit`
/// falls back to the missing-texture checkerboard, so a client that quietly
/// substitutes its own chrome looks "fine" while diverging from vanilla. The
/// families below are the ones no screen can render without:
///
/// * every container menu background — [`VanillaContainerTextureId::for_menu_id`]
///   deliberately maps no texture to the lectern's menu (17), a
///   `BookViewScreen`;
/// * `misc/unknown_pack`, the `PackSelectionScreen` placeholder;
/// * the `item/empty_armor_slot_*` `AbstractContainerScreen` placeholders;
/// * the code-cropped recipe-book panel and advancements window, the frame those
///   two screens paint themselves into.
pub(in crate::window) fn required_gui_sprites() -> Vec<String> {
    let mut required = Vec::new();
    for menu_id in (0..=24).chain(std::iter::once(u32::MAX)) {
        if let Some(id) = megu_ui::draw::VanillaContainerTextureId::for_menu_id(menu_id) {
            let sprite = installed_sprite_id(id.path());
            if !required.contains(&sprite) {
                required.push(sprite);
            }
        }
    }
    required.push(megu_ui::resource_packs_screen::UNKNOWN_PACK_SPRITE_KEY.to_owned());
    required.extend(
        crate::vanilla_gui_sprites::EMPTY_ARMOR_SLOT_SPRITES
            .iter()
            .map(|sprite| (*sprite).to_owned()),
    );
    // The two code-cropped panels are the only sheet crops vanilla cuts by hand.
    required.push("recipe_book/panel".to_owned());
    required.push("advancements/window".to_owned());
    required
}

/// The `id → placement` bindings `atlas` installs, resolved exactly the way the
/// window installs them: every packed named entry under its installed id with
/// the last binding winning (`GuiSpriteAtlas::insert_named_sprite`).
fn installed_named_bindings(
    atlas: &crate::vanilla_gui_sprites::VanillaGuiTextureAtlas,
) -> std::collections::BTreeMap<String, crate::vanilla_gui_sprites::SpriteAtlasEntry> {
    let mut bindings = std::collections::BTreeMap::new();
    for (name, entry) in &atlas.named_entries {
        bindings.insert(installed_sprite_id(name), *entry);
    }
    for (id, entry) in &atlas.entries {
        if let Some(key) = id.named_sprite_key() {
            bindings.insert(key.to_owned(), *entry);
        }
    }
    bindings
}

/// Boot self-check: report every required sprite `atlas` cannot supply as real
/// pixels.
///
/// This is the "zero silent grey fallback" gate — an empty report means the
/// loaded 1.21.1 client jar covered every family in [`required_gui_sprites`],
/// while a non-empty one names the exact chrome a screen would otherwise paint
/// with substitute vector/placeholder art.
pub(in crate::window) fn boot_sprite_self_check(
    atlas: &crate::vanilla_gui_sprites::VanillaGuiTextureAtlas,
) -> GuiSpriteBootReport {
    let bindings = installed_named_bindings(atlas);
    let missing = required_gui_sprites()
        .into_iter()
        .filter(|id| {
            !bindings
                .get(id)
                .is_some_and(|entry| entry.width > 0 && entry.height > 0)
        })
        .collect();
    GuiSpriteBootReport { missing }
}

#[cfg(test)]
mod tests {
    use super::{boot_sprite_self_check, pack_icon_key, pack_pack_icons, required_gui_sprites};
    use crate::title_branding::RgbaImage;
    use crate::vanilla_gui_sprites::test_fixtures::fixture_gui_jar;
    use crate::vanilla_gui_sprites::{
        EMPTY_ARMOR_SLOT_SPRITES, PACK_ICON_KEY_PREFIX, PACK_ICON_PX, UNKNOWN_PACK_SPRITE_KEY,
        load_vanilla_gui_from_jar_bytes,
    };

    /// Pillar 2: the boot check must fail closed. A client without the JAR has no
    /// required sprite at all, so every family is named instead of letting the
    /// procedural/vector chrome pass as loaded assets.
    #[test]
    fn boot_self_check_names_every_family_a_jar_has_to_supply() {
        let empty = load_vanilla_gui_from_jar_bytes(&b""[..], &[]);
        let report = boot_sprite_self_check(&empty.build_full_atlas());
        assert!(!report.is_ok());
        let required = required_gui_sprites();
        assert_eq!(
            report.missing.len(),
            required.len(),
            "the no-JAR report must name every required sprite: {:?}",
            report.missing
        );
        for sprite in [
            "container/inventory",
            "container/generic_54",
            UNKNOWN_PACK_SPRITE_KEY,
            "recipe_book/panel",
            "advancements/window",
        ]
        .into_iter()
        .chain(EMPTY_ARMOR_SLOT_SPRITES)
        {
            assert!(
                report.missing.iter().any(|missing| missing == sprite),
                "{sprite} must be reported missing: {:?}",
                report.missing
            );
        }
        // Menu 17 is the lectern (`BookViewScreen`): vanilla maps no container
        // panel to it, so the check must not demand one.
        assert!(!report
            .missing
            .iter()
            .any(|missing| missing == "container/lectern"));

        // The same check passes on a jar that carries every family.
        let assets = load_vanilla_gui_from_jar_bytes(&fixture_gui_jar(), &[]);
        let report = boot_sprite_self_check(&assets.build_full_atlas());
        assert!(
            report.is_ok(),
            "the fixture jar must satisfy the boot check: {:?} (notes: {:?})",
            report.missing,
            assets.notes
        );
    }

    /// A real local 1.21.1 client JAR must supply every required family. Point
    /// `MEGU_VANILLA_JAR` at one to run this; without it the check is skipped
    /// rather than passing vacuously.
    #[test]
    fn real_1211_jar_supplies_every_required_gui_sprite() {
        let Ok(path) = std::env::var("MEGU_VANILLA_JAR") else {
            eprintln!("MEGU_VANILLA_JAR unset: the real-JAR boot self-check was skipped");
            return;
        };
        let bytes = std::fs::read(&path).expect("read MEGU_VANILLA_JAR");
        let assets = load_vanilla_gui_from_jar_bytes(&bytes, &[]);
        let report = boot_sprite_self_check(&assets.build_full_atlas());
        assert!(
            report.is_ok(),
            "{path} is missing vanilla GUI sprites: {:?}",
            report.missing
        );
        assert!(
            assets.aux_sprites.contains_key(&pack_icon_key("vanilla")),
            "the client JAR's own pack.png must load as the vanilla pack icon"
        );
    }

    /// Pack icons bind as `pack_icon/<pack id>` and grow the atlas without
    /// moving any existing placement's pixels.
    #[test]
    fn pack_icons_bind_under_their_pack_id_without_moving_existing_uvs() {
        let assets = load_vanilla_gui_from_jar_bytes(&fixture_gui_jar(), &[]);
        let base = assets.build_full_atlas();
        let before = base.height;
        let icon = RgbaImage {
            width: 128,
            height: 128,
            rgba: [200u8, 30, 60, 255].repeat(128 * 128),
        };
        let grown = pack_pack_icons(&base, &[("file/test.zip".to_owned(), icon)])
            .expect("the icon must pack");
        assert_eq!(grown.height, before + PACK_ICON_PX);
        assert_eq!(pack_icon_key("file/test.zip"), "pack_icon/file/test.zip");
        assert_eq!(PACK_ICON_KEY_PREFIX, "pack_icon/");
        let cell = grown
            .named_entries
            .iter()
            .find(|(name, _)| *name == pack_icon_key("file/test.zip"))
            .expect("the icon must be bound")
            .1;
        assert_eq!((cell.width, cell.height), (PACK_ICON_PX, PACK_ICON_PX));
        // Existing placements keep their pixel rect: only the V scale changes.
        let old = base
            .named_entries
            .iter()
            .find(|(name, _)| name == "container/inventory.png")
            .expect("panel")
            .1;
        let new = grown
            .named_entries
            .iter()
            .find(|(name, _)| name == "container/inventory.png")
            .expect("panel")
            .1;
        let scale = before as f32 / grown.height as f32;
        assert!((new.uv_min[1] - old.uv_min[1] * scale).abs() < 1.0e-6);
        assert!((new.uv_max[1] - old.uv_max[1] * scale).abs() < 1.0e-6);
        assert!((new.uv_max[0] - old.uv_max[0]).abs() < 1.0e-6);
        // The cell holds the box-averaged icon pixels, not atlas leftovers.
        let cx = ((cell.uv_min[0] + cell.uv_max[0]) * 0.5 * grown.width as f32) as usize;
        let cy = ((cell.uv_min[1] + cell.uv_max[1]) * 0.5 * grown.height as f32) as usize;
        let at = (cy * grown.width as usize + cx) * 4;
        assert_eq!(&grown.rgba[at..at + 4], &[200, 30, 60, 255]);
    }
}
