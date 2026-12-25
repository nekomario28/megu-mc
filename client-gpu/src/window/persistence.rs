// SPDX-License-Identifier: LGPL-3.0-or-later
//! Disk lane: `options.txt` writes, replays, screenshots and the off-thread `DiskJob` worker.

use super::*;

// ---------------------------------------------------------------------------
// Background disk lane
//
// Every filesystem action a frame or input handler reaches — `options.txt`
// read-merge-write, Mod Manager staging, world/shader/replay listings, the mods
// folder, invite entropy, the deferred asset resolver — posts a [`DiskJob`]
// here instead of running on the winit thread. One named worker performs the
// jobs in submission order (two writers of `options.txt` can never interleave),
// and every completion comes back as a [`DiskReport`] that `poll_disk_lane`
// drains without blocking, which is where the error/status banners the
// synchronous code used to show are still raised.
// ---------------------------------------------------------------------------

/// A message the UI thread hands the background disk worker.
pub(in crate::window) enum DiskJob {
    /// Read-merge-write `options.txt` on the worker: only it knows the file's
    /// current text, so unrelated keys survive exactly as they did inline.
    MergeOptionsTxt {
        path: std::path::PathBuf,
        tmp: std::path::PathBuf,
        merge: OptionsTxtMerge,
        /// Status-line prefix for a failed write; `None` keeps the silent
        /// contract of the plamo-translation auto-enable path.
        label: Option<&'static str>,
    },
    /// Materialise a folder and hand it to the desktop opener.
    OpenFolder { dir: std::path::PathBuf },
    /// `<gameDir>/saves/` folder names for the Singleplayer screen.
    ScanWorlds { saves: std::path::PathBuf },
    /// `<gameDir>/shaderpacks/` entries for the shader screen.
    ScanShaderPacks { root: std::path::PathBuf },
    /// `<gameDir>/resourcepacks/` entries for the Resource Packs screen.
    ScanResourcePacks { root: std::path::PathBuf },
    /// Transactional Mod Manager apply: stage a generation, resolve jars from
    /// the editable mods folder and publish it.
    StageModProfile(Box<ModProfileStageRequest>),
    /// Next free `replay-<n>.megu-replay` index in the replay folder.
    NextReplayIndex { dir: std::path::PathBuf },
    /// Friend-host session entropy — one secret per invite.
    DrawHostSecrets { count: usize },
    /// Resolve version metadata and start the vanilla asset download worker.
    ResolveVanillaAssets {
        version_id: String,
        paths: crate::live_session::SessionPaths,
        stage: Arc<Mutex<DeferredBootstrapStage>>,
    },
}

/// Which `options.txt` merge the worker performs.
pub(in crate::window) enum OptionsTxtMerge {
    /// `resourcePacks:` — the stack the resource-pack screen owns.
    ResourcePacks(Vec<String>),
    /// The vanilla options sub-screens' `Options` fields (boxed: the settings
    /// bag dwarfs the resource-pack list).
    VanillaOptions(Box<UiSettings>),
}

/// What the disk worker reports back to the UI thread.
pub(in crate::window) enum DiskReport {
    /// `options.txt` settled; `status` is the write outcome the inline code
    /// used to return to its caller.
    OptionsTxt {
        status: Result<(), String>,
        label: Option<&'static str>,
    },
    Worlds(Vec<String>),
    ShaderPacks(Vec<megu_ui::shader_screen::ShaderPackScreenDefinition>),
    ResourcePacks(Vec<megu_ui::resource_packs_screen::ResourcePackEntry>),
    /// Result of the Mod Manager "open mods folder" action.
    FolderOpened(Result<(), String>),
    ModProfileStaged(Result<crate::mod_profile_tx::ProfileActivationDiff, String>),
    ReplayIndex {
        dir: std::path::PathBuf,
        next: u64,
    },
    HostSecrets(Vec<[u8; 16]>),
    /// A job panicked: the lane stays alive and the failure is visible.
    Crashed(&'static str),
}

impl DiskJob {
    /// Short label for the status line when the lane loses a job to a panic.
    fn label(&self) -> &'static str {
        match self {
            Self::MergeOptionsTxt { .. } => "options.txt",
            Self::OpenFolder { .. } => "Open mods folder",
            Self::ScanWorlds { .. } => "World list",
            Self::ScanShaderPacks { .. } => "Shader packs",
            Self::ScanResourcePacks { .. } => "Resource packs",
            Self::StageModProfile(_) => "Mod profile apply",
            Self::NextReplayIndex { .. } => "Replay save",
            Self::DrawHostSecrets { .. } => "Invite",
            Self::ResolveVanillaAssets { .. } => "Vanilla assets",
        }
    }
}

/// The UI thread's end of the disk lane.
pub(in crate::window) struct DiskLane {
    jobs: mpsc::Sender<DiskJob>,
    reports: mpsc::Receiver<DiskReport>,
}

impl DiskLane {
    /// Start the worker. `None` when the OS refuses the thread; callers surface
    /// that as a status line instead of silently dropping the work.
    pub(in crate::window) fn start() -> Option<Self> {
        let (jobs, jobs_rx) = mpsc::channel();
        let (reports_tx, reports) = mpsc::channel();
        thread::Builder::new()
            .name("megu-disk-io".to_owned())
            .spawn(move || disk_lane_worker(jobs_rx, reports_tx))
            .ok()?;
        Some(Self { jobs, reports })
    }

    /// Queue a job; `false` once the worker thread is gone.
    fn post(&self, job: DiskJob) -> bool {
        self.jobs.send(job).is_ok()
    }
}

/// Drain jobs one at a time in submission order so a `resourcePacks:` write and
/// a Mod Manager publish can never interleave. A panicking job is reported and
/// the lane keeps serving the rest of the queue.
pub(in crate::window) fn disk_lane_worker(jobs: mpsc::Receiver<DiskJob>, reports: mpsc::Sender<DiskReport>) {
    for job in jobs {
        let label = job.label();
        let completed =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_disk_job(job)));
        let report = match completed {
            Ok(Some(report)) => report,
            Ok(None) => continue,
            Err(_) => DiskReport::Crashed(label),
        };
        if reports.send(report).is_err() {
            break;
        }
    }
}

pub(in crate::window) fn run_disk_job(job: DiskJob) -> Option<DiskReport> {
    match job {
        DiskJob::MergeOptionsTxt {
            path,
            tmp,
            merge,
            label,
        } => {
            let old = std::fs::read_to_string(&path).unwrap_or_default();
            let body = match &merge {
                OptionsTxtMerge::ResourcePacks(selection) => {
                    merge_resource_pack_stack(&old, selection)
                }
                OptionsTxtMerge::VanillaOptions(settings) => {
                    let Some(body) = merge_vanilla_options(&old, settings) else {
                        return Some(DiskReport::OptionsTxt {
                            status: Ok(()),
                            label,
                        });
                    };
                    body
                }
            };
            let status = std::fs::write(&tmp, body.as_bytes())
                .map_err(|e| format!("write {}: {e}", tmp.display()))
                .and_then(|()| {
                    std::fs::rename(&tmp, &path)
                        .map_err(|e| format!("replace {}: {e}", path.display()))
                });
            Some(DiskReport::OptionsTxt { status, label })
        }
        DiskJob::OpenFolder { dir } => {
            let status = std::fs::create_dir_all(&dir)
                .map_err(|e| e.to_string())
                .and_then(|()| open_url(&dir.display().to_string()));
            Some(DiskReport::FolderOpened(status))
        }
        DiskJob::ScanWorlds { saves } => Some(DiskReport::Worlds(list_saved_worlds_at(&saves))),
        DiskJob::ScanShaderPacks { root } => {
            Some(DiskReport::ShaderPacks(scan_shader_packs(&root)))
        }
        DiskJob::ScanResourcePacks { root } => {
            Some(DiskReport::ResourcePacks(scan_resource_packs(&root)))
        }
        DiskJob::StageModProfile(request) => Some(DiskReport::ModProfileStaged(
            stage_user_edit_generation(&request),
        )),
        DiskJob::NextReplayIndex { dir } => Some(DiskReport::ReplayIndex {
            next: next_replay_index(&dir),
            dir,
        }),
        DiskJob::DrawHostSecrets { count } => Some(DiskReport::HostSecrets(
            (0..count).map(|_| host_secret_bytes()).collect(),
        )),
        DiskJob::ResolveVanillaAssets {
            version_id,
            paths,
            stage,
        } => {
            // The resolver owns its own thread: the manifest fetch is network
            // I/O and must not hold the lane's job order for seconds.
            spawn_deferred_asset_resolver(version_id, paths, stage);
            None
        }
    }
}

/// Highest existing `replay-<n>.megu-replay` index plus one (`0` when the
/// folder is missing or holds none). Disk lane only.
pub(in crate::window) fn next_replay_index(replay_dir: &std::path::Path) -> u64 {
    std::fs::read_dir(replay_dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_prefix("replay-"))
                .and_then(|name| name.strip_suffix(".megu-replay"))
                .and_then(|number| number.parse::<u64>().ok())
        })
        .max()
        .unwrap_or(0)
        .saturating_add(1)
}

impl GpuApp {
    /// Queue a disk job. A lane whose worker could not start (or already died)
    /// reports itself on the status line instead of dropping user work silently.
    pub(in crate::window) fn post_disk_job(&mut self, job: DiskJob) -> bool {
        let label = job.label();
        if self.disk_lane.as_ref().is_some_and(|lane| lane.post(job)) {
            return true;
        }
        self.status_line(format!("{label}: background disk lane is unavailable"));
        false
    }

    /// Queue the atomic `options.txt` rewrite for the fields this client owns.
    /// The read-merge-write happens on the lane; `label` picks the status-line
    /// prefix a failure reports to (`None` keeps a previously silent caller
    /// silent).
    pub(in crate::window) fn persist_options_txt(
        &mut self,
        game_dir: &std::path::Path,
        merge: OptionsTxtMerge,
        label: Option<&'static str>,
    ) {
        self.post_disk_job(DiskJob::MergeOptionsTxt {
            path: game_dir.join("options.txt"),
            tmp: game_dir.join(".options.txt.megu-tmp"),
            merge,
            label,
        });
    }

    /// Drain completed disk jobs. Called from `about_to_wait`, never from frame
    /// work, and never blocks: `try_recv` returns as soon as the queue is empty.
    pub(in crate::window) fn poll_disk_lane(&mut self) {
        let mut reports = Vec::new();
        if let Some(lane) = self.disk_lane.as_ref() {
            while let Ok(report) = lane.reports.try_recv() {
                reports.push(report);
            }
        }
        for report in reports {
            self.apply_disk_report(report);
        }
    }

    fn apply_disk_report(&mut self, report: DiskReport) {
        match report {
            DiskReport::OptionsTxt { status, label } => {
                if let (Err(err), Some(label)) = (status, label) {
                    self.status_line(format!("{label}: {err}"));
                }
            }
            DiskReport::Worlds(worlds) => self.apply_saved_worlds(worlds),
            DiskReport::ShaderPacks(packs) => {
                if self.shader_options_open {
                    self.apply_shader_pack_scan(packs);
                }
            }
            DiskReport::ResourcePacks(packs) => {
                if self.ui.screen == Screen::ResourcePacks {
                    self.apply_resource_pack_scan(packs);
                }
            }
            DiskReport::FolderOpened(status) => {
                if let Err(err) = status {
                    self.status_line(format!("Open mods folder: {err}"));
                }
            }
            DiskReport::ModProfileStaged(result) => self.apply_mod_profile_stage(result),
            DiskReport::ReplayIndex { dir, next } => self.write_instant_replay(&dir, next),
            DiskReport::HostSecrets(secrets) => self.finish_invite_request(&secrets),
            DiskReport::Crashed(label) => {
                self.status_line(format!("{label}: background disk job crashed"));
            }
        }
    }

    /// `WindowEvent::DroppedFile` staging hook: record the path, run the
    /// universal payload classifier, and surface its verdict. Nothing
    /// installs from the verdict alone — installable kinds carry a
    /// mandatory bilingual consent prompt the UI must still show.
    pub(in crate::window) fn record_dropped_file(&mut self, path: &std::path::Path) {
        let verdict = megu_ui::seamless_ux::DropPayloadClassifier::classify_path(path);
        let lang = self.ui.lang();
        self.last_dropped_file = Some(path.to_path_buf());
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        if let Some(prompt) = &verdict.prompt {
            self.status_line(format!(
                "{} {} {}{name}",
                prompt.title(lang),
                prompt.message(lang),
                tr(lang, "Import: ", "取り込み: "),
            ));
        } else {
            let reason = match &verdict.rejection {
                Some(r) => format!("{r:?}"),
                None => tr(lang, "unrecognized payload", "未対応のペイロード").to_owned(),
            };
            self.status_line(format!(
                "{}{name}: {reason}",
                tr(
                    lang,
                    "Dropped file rejected: ",
                    "ドロップされたファイルは拒否されました: "
                ),
            ));
        }
    }

    pub(in crate::window) fn save_instant_replay(&mut self) {
        let Some(live) = self.live.as_ref() else {
            self.status_line("No live session is available to save a replay");
            return;
        };
        if live.replay_ring.frames().is_empty() {
            self.status_line("No replay packets have been captured in this session");
            return;
        }
        if self.pending_replay_save {
            self.status_line("Replay save is already in progress");
            return;
        }
        // The folder scan picks the file name, so it runs on the disk lane; the
        // write itself lands from `write_instant_replay` when the index arrives.
        let replay_dir = self
            .session_paths
            .game_dir
            .as_deref()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join("replays");
        if self.post_disk_job(DiskJob::NextReplayIndex { dir: replay_dir }) {
            self.pending_replay_save = true;
        }
    }

    /// Write the 60-second replay into the index the lane reserved.
    fn write_instant_replay(&mut self, replay_dir: &std::path::Path, next: u64) {
        self.pending_replay_save = false;
        let Some(live) = self.live.as_ref() else {
            self.status_line("No live session is available to save a replay");
            return;
        };
        if live.replay_ring.frames().is_empty() {
            self.status_line("No replay packets have been captured in this session");
            return;
        }
        let path = replay_dir.join(format!("replay-{next}.megu-replay"));
        match live.replay_ring.save_to_file(
            &path,
            self.config.mc_version.parse().unwrap_or(767),
            self.last_server_address.as_deref().unwrap_or("local world"),
        ) {
            Ok(summary) => self.status_line(format!(
                "Saved 60s replay ({} frames, {:.1} KB)",
                summary.frame_count,
                summary.payload_bytes as f64 / 1024.0
            )),
            Err(error) => self.status_line(format!("Replay save failed: {error}")),
        }
    }
}
