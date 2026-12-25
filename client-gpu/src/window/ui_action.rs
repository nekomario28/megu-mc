// SPDX-License-Identifier: LGPL-3.0-or-later
//! `dispatch_ui_action` and the per-family UI dispatchers that lower screen actions to wire commands.

use super::*;

impl GpuApp {
    /// Apply a Vanilla container hotkey to the hovered slot and forward
    /// its click-window action to the live session.
    pub fn handle_container_slot_hotkey(&mut self, key: ContainerSlotHotkey) -> bool {
        let action = self
            .container_screen
            .as_mut()
            .and_then(|screen| screen.handle_slot_hotkey(key));
        if let Some(action) = action {
            if let Some(live) = &mut self.live {
                Self::forward_click_action(live, action);
            }
            true
        } else {
            false
        }
    }

    /// End a server-reported bed overlay through the live stop-sleeping action.
    pub fn leave_bed(&mut self) -> bool {
        let Some(live) = self.live.as_mut().filter(|live| live.is_sleeping()) else {
            return false;
        };
        live.send_stop_sleeping();
        true
    }

    /// Apply a [`UiAction`] that needs no event loop. `QuitGame` is handled
    /// inside `apply_ui_action` instead — it owns `event_loop.exit()`.
    pub fn dispatch_ui_action(&mut self, action: &UiAction) {
        match action {
            UiAction::OpenScreen(screen) => {
                if *screen == Screen::Singleplayer {
                    self.refresh_singleplayer_worlds();
                }
                if *screen == Screen::Multiplayer {
                    self.refresh_multiplayer_servers();
                }
                if *screen == Screen::ResourcePacks {
                    self.refresh_resource_packs_screen();
                }
                // Both screens read `megu-friends.toml` + the FRL3
                // identity; reload on entry so a hand-edited file or a
                // late-bound relay address is picked up.
                if matches!(*screen, Screen::Friends | Screen::Multiplayer) {
                    self.load_friends_state();
                }
                self.ui.navigate(*screen);
            }
            UiAction::Back => {
                if self.live.is_some() {
                    self.paused = self.ui.screen != Screen::InGameHud;
                    self.maybe_regrab();
                }
                // Mod Manager Done/Back lands here (`ModManagerAction::Close`
                // flattens to `Back`); a staged or applied
                // non-hot-reload toggle kicks the in-process reload.
                self.maybe_soft_reload_mods();
            }
            UiAction::SettingsChanged => {
                let settings = self.ui.settings.clone();
                // A rebind can strand a key that is physically still down: the
                // new binding model no longer maps it, so its release never
                // arrives and the movement/sneak/sprint axis stays latched.
                // Vanilla's `KeyMapping` release-on-rebind covers the same
                // hazard; the model's own canonical rendering is the comparison,
                // so a video slider never disturbs held input.
                let prior_binds = self.persisted_settings.options_txt_key_binds();
                // Atomic persistence: overlay the mapped keys onto the
                // last loaded file state (file-only keys survive), then
                // the save guard writes only on real byte changes.
                self.persisted_settings =
                    ui_to_client_settings(&settings, &self.persisted_settings);
                if self.persisted_settings.options_txt_key_binds() != prior_binds {
                    self.clear_gameplay_controls();
                }
                if let Some(selection) = self.ui.shader_packs.pending() {
                    self.persisted_settings.shader_pack = Some(selection.pack_id);
                    self.persisted_settings.shader_profile = selection.profile;
                }
                self.apply_settings(&settings);
                self.reload_locale_assets_if_changed();
                // The vanilla options sub-screens write back through
                // `options.txt`'s own keys, preserving every key this
                // client does not own. The lane does the read-merge-write.
                if let Some(game_dir) = self.session_paths.game_dir.clone() {
                    let merge = OptionsTxtMerge::VanillaOptions(Box::new(settings));
                    self.persist_options_txt(&game_dir, merge, Some("options.txt"));
                }
                self.settings_save_guard.mark_dirty();
                if let Err(err) = self
                    .settings_save_guard
                    .flush_if_dirty(&self.persisted_settings, &self.settings_path)
                {
                    self.status_line(format!("Settings save: {err}"));
                }
                // Per-world host toggles persist into the hosted world's
                // own `server.toml`, not the global client settings.
                self.sync_host_anticheat_toggles();
            }
            UiAction::StartSingleplayer => {
                if let Err(err) = self.start_singleplayer() {
                    self.status_line(format!("Singleplayer: {err}"));
                }
            }
            UiAction::PlayWorld { name, seed } => {
                let payload = self.ui.create_world_payload();
                let blank_seed_create = payload.name == name.as_str()
                    && !self
                        .ui
                        .singleplayer
                        .worlds
                        .iter()
                        .any(|world| world == name);
                let create_options = (seed.is_some() || blank_seed_create)
                    .then(|| payload.launch_options());
                if let Err(err) = self.start_singleplayer_world(name, *seed, create_options) {
                    self.status_line(format!("Singleplayer {name:?}: {err}"));
                }
            }
            UiAction::StartMultiplayer => {
                if let Err(err) = self.join_multiplayer() {
                    self.status_line(format!("Multiplayer: {err}"));
                }
            }
            UiAction::JoinServer { address, port } => {
                self.connect_to(address.clone(), *port);
            }
            UiAction::ApplyModSync(entries) => {
                let count = entries.len();
                self.status_line(format!("Server mod sync accepted ({count} entries)"));
                self.ui.push_toast(
                    megu_ui::qol_helpers::ToastKind::Info,
                    if self.ui.lang() == megu_ui::state::UiLang::Ja {
                        "サーバーMod同期を承認しました"
                    } else {
                        "Server mod sync accepted"
                    },
                    &format!("{count} entries"),
                );
                if self.live.is_some() {
                    self.ui.navigate(Screen::InGameHud);
                    self.maybe_regrab();
                } else {
                    self.ui.go_title();
                }
            }
            UiAction::DeclineModSync => {
                self.ui.pending_mod_sync.clear();
                self.status_line("Server mod sync declined");
                if self.live.is_some() {
                    self.ui.navigate(Screen::InGameHud);
                    self.maybe_regrab();
                } else {
                    self.ui.go_title();
                }
            }
            UiAction::ConfirmModSyncDownload => self.start_mod_sync_download(),
            UiAction::CancelModSync => {
                self.mod_sync_generation = self.mod_sync_generation.wrapping_add(1);
                if let Some(worker) = &self.mod_sync_worker {
                    worker.cancel();
                }
                self.mod_sync_worker = None;
                self.ui.go_title();
            }
            UiAction::SaveInstantReplay => self.save_instant_replay(),
            UiAction::SaveServer {
                name,
                address,
                port,
            } => {
                if let Err(err) = self.save_server_entry(name, address, *port) {
                    self.multiplayer_error(&err);
                }
            }
            UiAction::EditServer {
                index,
                name,
                address,
                port,
            } => {
                if let Err(err) = self.edit_server_entry(*index, name, address, *port) {
                    self.multiplayer_error(&err);
                }
            }
            UiAction::DeleteServer { index } => {
                if let Err(err) = self.delete_server_entry(*index) {
                    self.multiplayer_error(&err);
                }
            }
            UiAction::RenameWorld { old_name, new_name } => {
                if let Err(err) = self.rename_singleplayer_world(old_name, new_name) {
                    self.status_line(format!("Rename world: {err}"));
                }
            }
            UiAction::DeleteWorld { name } => {
                if let Err(err) = self.delete_singleplayer_world(name) {
                    self.status_line(format!("Delete world: {err}"));
                }
            }
            UiAction::JoinWithCode(code) => {
                if let Err(err) = self.join_with_code(*code) {
                    self.status_line(format!("Join with code: {err}"));
                }
            }
            UiAction::GenerateInvite => {
                // `/dev/urandom` is a file read: the lane draws the session
                // secret and `finish_invite_request` registers the code.
                self.post_disk_job(DiskJob::DrawHostSecrets { count: 1 });
            }
            UiAction::CopyInvite(code) => {
                // The code stays visible on the Friends screen; the
                // status line says which store actually holds it (a
                // headless/missing-tool session only has the in-app
                // buffer).
                match self.clipboard.set_text(code) {
                    ClipboardOutcome::System => {
                        self.status_line(format!("Invite code {code} copied to clipboard"))
                    }
                    ClipboardOutcome::Fallback => {
                        self.status_line(format!("Invite code {code} copied (in-app buffer)"))
                    }
                }
            }
            UiAction::RevokeInvite => {
                self.ui.active_invite = None;
                match self.friend_host.as_mut().map(|host| host.revoke()) {
                    None => self.status_line("Invite revoked (no live relay session)"),
                    Some(Ok(())) => self.status_line("Invite revoked"),
                    Some(Err(err)) => self.status_line(format!("Revoke invite: {err}")),
                }
                self.friend_host = None;
            }
            UiAction::ShowAdvancements => {
                self.advancements_open = false;
                if let Some(live) = self.live.as_ref() {
                    let nodes = live
                        .advancements
                        .iter()
                        .map(|(key, adv)| {
                            let done = live.advancement_progress.get(key).map_or(0, |p| p.done);
                            AdvancementNode {
                                key: key.clone(),
                                parent_id: adv.parent_id.clone(),
                                tab: AdvancementTab::from_key(key).unwrap_or(AdvancementTab::Story),
                                title: if adv.title.is_empty() {
                                    key.clone()
                                } else {
                                    adv.title.clone()
                                },
                                description: adv.description.clone(),
                                frame: AdvancementFrame::from_id(adv.frame_type),
                                hidden: adv.hidden,
                                x: adv.x,
                                y: adv.y,
                                done,
                                criteria_total: adv.criteria_total,
                                icon_item_id: adv.icon_item_id.clone(),
                                background: adv.background.clone(),
                            }
                        })
                        .collect();
                    let selected_tab = live
                        .advancements_tab
                        .as_deref()
                        .and_then(AdvancementTab::from_key);
                    self.ui.advancements.sync(nodes, selected_tab);
                }
                self.ui.open_advancements();
                if let Some(live) = &mut self.live {
                    live.seen_advancements(Some(self.ui.advancements.active_tab.root_key()));
                }
                self.set_cursor_grab(false);
            }
            UiAction::ShowStatistics => {
                // Vanilla `StatsScreen`: lower the session's `award_stats`
                // counters into rows the screen paints, and ask the server for
                // its full counter book (`client_command` REQUEST_STATS) when a
                // session is up — the screen shows whatever already synced.
                let (rows, unresolved) = self
                    .live
                    .as_ref()
                    .map(statistic_rows)
                    .unwrap_or_default();
                self.ui.statistics.sync(rows);
                if unresolved > 0 {
                    self.status_line(format!(
                        "Statistics: {unresolved} counters use a stat type this build cannot name"
                    ));
                }
                if let Some(live) = self.live.as_mut() {
                    live.request_statistics();
                }
                self.ui.open_statistics();
                self.set_cursor_grab(false);
            }
            UiAction::OpenShaderOptions => {
                self.open_shader_options();
            }
            UiAction::OpenUrl(url) => {
                if let Err(err) = open_url(url) {
                    self.status_line(format!("Open link: {err}"));
                }
            }
            UiAction::SubmitCrashReport => self.handle_submit_crash_report(),
            UiAction::PerformRespawn => {
                // The death screen stays up until the server's
                // respawn/health recovery clears `live.death`; only the
                // packet dispatch happens here. A refused request
                // surfaces on the status line instead of failing silent.
                let sent = self
                    .live
                    .as_mut()
                    .is_some_and(|live| live.request_respawn());
                if !sent {
                    self.status_line("Respawn: request not available");
                }
            }
            UiAction::LeaveWorld => {
                // A player-initiated exit is never re-dialed: the opt-in
                // auto-reconnect controller stays inert until the next
                // *unexpected* drop.
                self.ui.auto_reconnect.on_intentional_disconnect();
                self.leave_world_for_title();
            }
            UiAction::ModManager(action) => self.dispatch_mod_manager_action(action),
            UiAction::OpenResourcePacks => {
                self.refresh_resource_packs_screen();
                self.ui.open_resource_packs();
            }
            UiAction::ApplyResourcePacks(ids) => {
                self.apply_resource_pack_selection(ids);
            }
            UiAction::OpenResourcePackFolder => {
                let dir = self.resource_packs_dir();
                self.post_disk_job(DiskJob::OpenFolder { dir });
            }
            UiAction::RecipeBrowser(action) => self.dispatch_recipe_browser_action(action),
            // Copy buttons on friend rows/guest links — same honest
            // reporting as `CopyInvite`: system store vs in-app buffer,
            // with a truncated preview so the click reads back what it
            // copied.
            UiAction::CopyText(text) => match self.clipboard.set_text(text) {
                ClipboardOutcome::System => self.status_line(format!(
                    "Copied to clipboard: {}",
                    truncate_for_status(text)
                )),
                ClipboardOutcome::Fallback => self.status_line(format!(
                    "Copied (in-app buffer): {}",
                    truncate_for_status(text)
                )),
            },
            UiAction::AddFriend { name, friend_id } => self.add_friend(name, friend_id),
            UiAction::RemoveFriend { friend_id } => self.remove_friend(friend_id),
            UiAction::SetFriendShareMode(mode) => self.set_friend_share_mode(*mode),
            UiAction::SetFriendSelected {
                friend_id,
                selected,
            } => self.set_friend_selected(friend_id, *selected),
            UiAction::SaveRelayAddr { addr } => self.save_relay_addr(addr),
            UiAction::GenerateGuestLink { friend_id } => self.generate_guest_link(friend_id),
            UiAction::JoinFriendWorld { index } => {
                if let Err(err) = self.join_friend_world(*index) {
                    self.status_line(format!("Friend world: {err}"));
                }
            }
            UiAction::JoinGuestLink { link } => {
                if let Err(err) = self.join_guest_link(link) {
                    self.status_line(format!("Guest link: {err}"));
                }
            }
            UiAction::OpenClaims => {
                self.open_or_toggle_claims_ui();
            }
            UiAction::Claims(action) => {
                if *action == ClaimsUiAction::Close {
                    self.maybe_regrab();
                } else if let Some(wire_action) = claims_ui_action_to_wire(action) {
                    if let Some(live) = &self.live {
                        if !live.send_claims_action(wire_action) {
                            self.status_line("Claims: failed to send action");
                        }
                    } else {
                        self.status_line("Claims: no live session");
                    }
                }
            }
            UiAction::CloseSignEditor => self.finish_sign_editor(true),
            UiAction::SaveCommandBlock(state) => {
                if let Some(live) = &self.live {
                    let mode = match state.mode {
                        megu_ui::state::CommandBlockMode::Chain => 0,
                        megu_ui::state::CommandBlockMode::Repeat => 1,
                        megu_ui::state::CommandBlockMode::Impulse => 2,
                    };
                    let mut flags = 0u8;
                    if state.track_output {
                        flags |= 0x01;
                    }
                    if state.conditional {
                        flags |= 0x02;
                    }
                    if state.always_active {
                        flags |= 0x04;
                    }
                    live.send_set_command_block(
                        state.block_pos,
                        state.command.clone(),
                        mode,
                        flags,
                    );
                } else {
                    self.status_line("Command block: no live session");
                }
            }
            UiAction::SaveStructureBlock { state, action } => {
                if let Some(live) = &self.live {
                    let action_ord = match action {
                        megu_ui::state::StructureBlockAction::Update => 0,
                        megu_ui::state::StructureBlockAction::Save => 1,
                        megu_ui::state::StructureBlockAction::Load => 2,
                        megu_ui::state::StructureBlockAction::DetectSize => 3,
                    };
                    let mode_ord = match state.mode {
                        megu_ui::state::StructureBlockMode::Save => 0,
                        megu_ui::state::StructureBlockMode::Load => 1,
                        megu_ui::state::StructureBlockMode::Corner => 2,
                        megu_ui::state::StructureBlockMode::Data => 3,
                    };
                    let mirror_ord = match state.mirror {
                        megu_ui::state::StructureMirror::None => 0,
                        megu_ui::state::StructureMirror::LeftRight => 1,
                        megu_ui::state::StructureMirror::FrontBack => 2,
                    };
                    let rotation_ord = match state.rotation {
                        megu_ui::state::StructureRotation::None => 0,
                        megu_ui::state::StructureRotation::Clockwise90 => 1,
                        megu_ui::state::StructureRotation::Clockwise180 => 2,
                        megu_ui::state::StructureRotation::Counterclockwise90 => 3,
                    };
                    let offset = [
                        state.offset[0].clamp(-48, 48) as i8,
                        state.offset[1].clamp(-48, 48) as i8,
                        state.offset[2].clamp(-48, 48) as i8,
                    ];
                    let size = [
                        state.size[0].clamp(0, 48) as i8,
                        state.size[1].clamp(0, 48) as i8,
                        state.size[2].clamp(0, 48) as i8,
                    ];
                    let seed = state.seed.trim().parse::<i64>().unwrap_or(0);
                    let mut flags = 0u8;
                    if state.ignore_entities {
                        flags |= 0x01;
                    }
                    if state.show_air {
                        flags |= 0x02;
                    }
                    if state.show_bounding_box {
                        flags |= 0x04;
                    }
                    live.send_set_structure_block(
                        state.block_pos,
                        action_ord,
                        mode_ord,
                        state.name.clone(),
                        offset,
                        size,
                        mirror_ord,
                        rotation_ord,
                        String::new(),
                        state.integrity,
                        seed,
                        flags,
                    );
                } else {
                    self.status_line("Structure block: no live session");
                }
            }
            UiAction::SaveJigsawBlock(state) => {
                if let Some(live) = &self.live {
                    let joint = match state.joint {
                        megu_ui::state::JigsawJointType::Rollable => "rollable",
                        megu_ui::state::JigsawJointType::Aligned => "aligned",
                    };
                    live.send_set_jigsaw_block(
                        state.block_pos,
                        state.name.clone(),
                        state.target.clone(),
                        state.target_pool.clone(),
                        state.final_state.clone(),
                        joint.to_owned(),
                        0,
                        0,
                    );
                } else {
                    self.status_line("Jigsaw block: no live session");
                }
            }
            UiAction::GenerateJigsaw {
                block_pos,
                levels,
                keep_jigsaws,
            } => {
                if let Some(live) = &self.live {
                    live.send_jigsaw_generate(*block_pos, i32::from(*levels), *keep_jigsaws);
                } else {
                    self.status_line("Jigsaw generate: no live session");
                }
            }
            _ => {}
        }
        // Screen navigations change whether IME is allowed — settle the
        // flag here so the headless dispatch path stays consistent.
        self.update_ime();
    }

    fn dispatch_mod_manager_action(&mut self, action: &megu_ui::mod_manager::ModManagerAction) {
        use megu_ui::mod_manager::ModManagerAction as Action;
        match action {
            Action::OpenModrinthBrowser => {
                if let Err(err) = open_url("https://modrinth.com/mods") {
                    self.status_line(format!("Open Modrinth: {err}"));
                }
            }
            Action::OpenModsFolder => {
                // Creating the folder and handing it to the desktop opener are
                // both blocking syscalls; the lane reports a failure back.
                let dir = self.mods_root();
                self.post_disk_job(DiskJob::OpenFolder { dir });
            }
            Action::OpenUrl(url) => {
                if let Err(err) = open_url(url) {
                    self.status_line(format!("Open link: {err}"));
                }
            }
            Action::ConfigureMod(mod_id) => {
                self.status_line(format!("Mod configuration for {mod_id} is not available"));
            }
            Action::DownloadMissingFromModrinth {
                mod_id,
                missing_deps,
            } => {
                self.start_missing_dependency_resolution(mod_id, missing_deps);
            }
            Action::ApplyChanges {
                enabled_ids,
                disabled_ids,
                requires_soft_restart: _,
            } => {
                self.apply_mod_manager_changes(enabled_ids, disabled_ids);
            }
            Action::RollbackModProfile => self.rollback_mod_profile(),
            Action::SelectPlamoPreset(_) => self.refresh_plamo_panel_status(),
            Action::InstallOrTranslatePlamo(preset) => self.start_plamo_work(*preset),
            Action::CancelPlamo => self.cancel_plamo_work(),
            Action::ToggleAutoTranslationPack(enabled) => {
                self.toggle_auto_translation_pack(*enabled);
            }
            Action::ResolveMissingDependencyConsent(decision) => {
                self.resolve_missing_dependency_consent(*decision);
            }
            Action::Close => {}
        }
    }

    /// Persist a redacted local crash report on explicit user confirmation from
    /// the CrashRecovery screen, strictly honoring `settings.qol.crash_report_mode`.
    pub(in crate::window) fn handle_submit_crash_report(&mut self) {
        if self.ui.settings.qol.crash_report_mode == megu_ui::state::CrashReportMode::Off {
            self.status_line("Crash reporting is off (nothing saved or sent)");
            return;
        }
        let (kind_label, summary) = self
            .ui
            .crash
            .as_ref()
            .map(|c| (c.error_kind.clone(), c.detail_message.clone()))
            .unwrap_or_else(|| ("crash_recovery".to_string(), "client crash".to_string()));
        let crash_dir = self
            .config
            .game_dir
            .as_deref()
            .map(|dir| dir.join("crash-reports"))
            .unwrap_or_else(|| std::path::PathBuf::from("crash-reports"));
        let mut env = megu_client::crash_reporter::ReportEnv::detect();
        env.mc_version = self.config.mc_version.clone();
        env.engine_version = format!("{} {}", crate::CLIENT_GPU_NAME, env!("CARGO_PKG_VERSION"));
        env.subsystem = Some("client-gpu".to_string());
        let mut report = megu_client::crash_reporter::capture_panic_context(
            &env,
            megu_client::crash_reporter::ReportKind::Crash,
            &kind_label,
            &summary,
            None,
        );
        if let Some(details) = self
            .live
            .as_ref()
            .map(|live| live.world.custom_report_details.as_slice())
            .filter(|details| !details.is_empty())
        {
            report.append_custom_report_details(details);
        }
        match megu_client::crash_reporter::write_local_report(&crash_dir, &report) {
            Ok(path) => self.status_line(format!(
                "Redacted crash report saved: {} (fp {})",
                path.display(),
                report.fingerprint
            )),
            Err(err) => {
                self.ui.crash_sent = false;
                self.status_line(format!("Crash report save failed: {err}"));
            }
        }
    }

    /// The recipe browser's only host-facing actions today are the recipe browser `+`
    /// transfer and `Close` (bookmark/toggle mutations are state-internal,
    /// and MachineTutorial opens through the `W` hotkey or the browser's own `P`
    /// key — both feed `browser.machine_tutorial`, no host action is emitted).
    /// `TransferToCraftingGrid` sends the serverbound `place_recipe`
    /// packet on a live session or surfaces an explicit status when
    /// offline — it is never dropped on the floor.
    pub(in crate::window) fn dispatch_recipe_browser_action(&mut self, action: &RecipeBrowserAction) {
        match action {
            RecipeBrowserAction::TransferToCraftingGrid {
                recipe_id,
                max_craft,
            } => {
                let window_id = self
                    .container_screen
                    .as_ref()
                    .map(|screen| screen.window_id)
                    .or_else(|| {
                        self.live.as_ref().and_then(|live| {
                            live.open_screen
                                .as_ref()
                                .map(|s| s.window_id.clamp(0, 255) as u8)
                        })
                    })
                    .unwrap_or(0);
                // `make_all` is vanilla's shift-click fill-all flag: request
                // it whenever the inventory could run the recipe more than
                // once, so `+` fills the grid like a shift-click.
                let make_all = *max_craft > 1;
                match &mut self.live {
                    Some(live) => match live.status {
                        SessionStatus::Playing => {
                            if live.send_place_recipe(window_id, recipe_id, make_all) {
                                self.status_line(format!("Placing {recipe_id} in the grid"));
                            } else {
                                self.status_line(format!(
                                    "Place recipe {recipe_id}: send queue busy"
                                ));
                            }
                        }
                        SessionStatus::Connecting => {
                            self.status_line(format!("Place recipe {recipe_id}: still connecting"))
                        }
                        SessionStatus::Disconnected(_) | SessionStatus::Failed(_) => {
                            self.status_line(format!("Place recipe {recipe_id}: not connected"))
                        }
                    },
                    None => self.status_line(format!("Place recipe {recipe_id}: not connected")),
                }
            }
            RecipeBrowserAction::Close => {
                if self.container_screen.is_some() && self.ui.screen == Screen::InGameHud {
                    self.ui.recipe_browser.detail = None;
                    self.ui.settings.qol.recipe_overlay_enabled = false;
                } else {
                    self.container_suspended_for_recipe = false;
                    self.ui
                        .handle_input(UiInputEvent::KeyPressed(UiKey::Escape));
                }
            }
        }
    }

    /// The event-loop-free text feed tests use — mirrors how
    /// [`dispatch_input`](Self::dispatch_input) bypasses
    /// `ActiveEventLoop`. IME commits and pastes route identically.
    pub fn dispatch_committed_text(&mut self, text: &str) {
        for action in self.committed_text_actions(text) {
            self.dispatch_ui_action(&action);
        }
    }

    /// Emit the wire shape each [`megu_ui::creative_screen::CreativeMouseAction`]
    /// stands for.
    pub fn dispatch_creative_mouse_actions(
        &mut self,
        actions: Vec<megu_ui::creative_screen::CreativeMouseAction>,
    ) {
        use megu_ui::creative_screen::CreativeMouseAction;
        for action in actions {
            match action {
                CreativeMouseAction::SetSlot { slot, item } => {
                    let (item_id, count) = creative_wire_stack(item.as_ref());
                    if let Some(live) = &mut self.live {
                        live.send_creative_mode_slot(slot, item_id, count);
                        live.play_ui_click();
                    }
                }
                CreativeMouseAction::DropCarried { stack } => {
                    let (item_id, count) = creative_wire_stack(stack.as_ref());
                    if let Some(live) = &mut self.live {
                        live.send_creative_mode_slot(-1, item_id, count);
                        live.play_ui_click();
                    }
                }
                CreativeMouseAction::ClearAllInventory => {
                    if let Some(live) = &mut self.live {
                        for slot in CREATIVE_FIRST_SLOT..=CREATIVE_LAST_SLOT {
                            live.send_creative_mode_slot(slot, 0, 0);
                        }
                        live.play_ui_click();
                    }
                }
                CreativeMouseAction::Close => {
                    self.close_creative_inventory();
                }
                // Screen-local outcomes: the click already moved the tab, the
                // search focus or the page inside the model.
                CreativeMouseAction::SelectTab { .. }
                | CreativeMouseAction::FocusSearch
                | CreativeMouseAction::Scroll { .. } => {}
            }
        }
    }

    pub fn dispatch_book_action(&mut self, action: megu_ui::gameplay_screens::BookEditorAction) {
        match action {
            megu_ui::gameplay_screens::BookEditorAction::Save { slot, pages, title } => {
                let Some(live) = &mut self.live else {
                    self.status_line("Book save failed: not connected; draft retained".to_owned());
                    return;
                };
                if !matches!(live.status, SessionStatus::Playing) {
                    self.status_line(
                        "Book save failed: session is not playing; draft retained".to_owned(),
                    );
                    return;
                }
                // Inventory menu slots 36..=44 map to Protocol 767's
                // hotbar slot indices 0..=8 in edit_book.
                let Some(hotbar_slot) = book_hotbar_slot(slot) else {
                    self.status_line(
                        "Book save failed: invalid hotbar slot; draft retained".to_owned(),
                    );
                    return;
                };
                let signed = title.is_some();
                if live.send_edit_book(hotbar_slot, pages, title) {
                    self.book_editor = None;
                    self.status_line(if signed {
                        "Book signed and saved".to_owned()
                    } else {
                        "Book saved".to_owned()
                    });
                    self.maybe_regrab();
                } else {
                    self.status_line(
                        "Book save failed: network queue unavailable; draft retained".to_owned(),
                    );
                }
            }
            megu_ui::gameplay_screens::BookEditorAction::Close => {
                self.book_editor = None;
                self.maybe_regrab();
            }
        }
    }

    /// Forward one UI click action as the matching `container_click` /
    /// `container_button_click` serverbound packet on the worker.
    pub(in crate::window) fn forward_click_action(
        live: &mut LiveSession,
        action: megu_ui::container_screen::ClickWindowAction,
    ) {
        let changed: Vec<(i16, Vec<u8>)> = action
            .changed_slots
            .iter()
            .map(|change| {
                (
                    change.slot,
                    Self::encode_clicked_stack(
                        live,
                        action.window_id,
                        change.slot,
                        change.stack.item_id as i32,
                        i32::from(change.stack.count),
                    ),
                )
            })
            .collect();
        let carried = match action.carried_item.as_ref() {
            Some(stack) => Self::encode_clicked_stack(
                live,
                action.window_id,
                -1,
                stack.item_id as i32,
                i32::from(stack.count),
            ),
            None => encode_slot_stack(0, 0),
        };
        live.container_click(
            action.window_id,
            action.state_id,
            action.slot,
            action.button,
            i32::from(action.mode),
            changed,
            carried,
        );
    }

    /// Encode one clicked `Slot`. The UI owns the predicted count, but the
    /// authoritative stack (window 0 inventory or the open container) owns
    /// the component patch — copying it keeps enchantments, custom names,
    /// and durability intact instead of emitting an empty patch list.
    /// `slot == -1` addresses the carried (cursor) stack.
    pub(in crate::window) fn encode_clicked_stack(
        live: &LiveSession,
        window_id: u8,
        slot: i16,
        item_id: i32,
        count: i32,
    ) -> Vec<u8> {
        if count <= 0 {
            return encode_slot_stack(0, 0);
        }
        let authoritative = if slot < 0 {
            live.authoritative_carried_stack(window_id)
        } else {
            live.authoritative_container_stack(window_id, slot)
        };
        if let Some(stack) = authoritative.filter(|stack| stack.item_id == item_id) {
            let mut patched = stack.clone();
            patched.count = count;
            if let Ok(wire) = encode_item_stack_components(&patched) {
                return wire;
            }
        }
        encode_slot_stack(item_id, count)
    }

    pub(in crate::window) fn dispatch_workstation_action(&mut self, action: WorkstationAction) {
        let Some(live) = &mut self.live else {
            return;
        };
        live.dispatch_workstation_action(&action);
    }
}

/// Protocol-767 registries the statistics screen resolves row labels from.
///
/// `ProtocolTable::v767_builtin` is rebuilt per call, so the screen keeps one
/// table for the process: `minecraft:stat_type` gives a counter its tab,
/// `minecraft:custom_stat` / `minecraft:block` / `minecraft:item` /
/// `minecraft:entity_type` give it its label key.
fn statistics_registry() -> &'static megu_proto::table::ProtocolTable {
    use std::sync::OnceLock;
    static TABLE: OnceLock<megu_proto::table::ProtocolTable> = OnceLock::new();
    TABLE.get_or_init(megu_proto::table::ProtocolTable::v767_builtin)
}

/// Display fallback for a registry name when the language table has no entry:
/// the resource path in title case (`interact_with_lectern` →
/// `Interact With Lectern`). Vanilla would localize the row through
/// `StatisticRow::label_key`; this only keeps the list readable before assets
/// load.
fn registry_fallback_label(id: &str) -> String {
    let path = id.rsplit_once(':').map_or(id, |(_, path)| path);
    let mut out = String::with_capacity(path.len());
    for word in path.split(['_', '/', '.']).filter(|word| !word.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    out
}

/// Lower the session's `award_stats` counters into `StatsScreen` rows.
///
/// The wire category is a `minecraft:stat_type` registry id and the statistic
/// is an id in that type's own registry, so every tab and label comes from
/// registry data. Counters whose ids this build cannot name are counted and
/// reported instead of being filed under an invented tab.
pub(in crate::window) fn statistic_rows(live: &LiveSession) -> (Vec<megu_ui::state::StatisticRow>, usize) {
    use megu_ui::state::{StatisticRow, StatisticsTab};

    let table = statistics_registry();
    let mut rows = Vec::with_capacity(live.world.statistics.len());
    let mut unresolved = 0usize;
    for (&(category, statistic), &value) in &live.world.statistics {
        let Some(stat_type) = u32::try_from(category)
            .ok()
            .and_then(|id| table.registry_name("minecraft:stat_type", id))
        else {
            unresolved += 1;
            continue;
        };
        let Some(tab) = StatisticsTab::from_stat_type(stat_type) else {
            unresolved += 1;
            continue;
        };
        let Ok(stat_id) = u32::try_from(statistic) else {
            unresolved += 1;
            continue;
        };
        let type_path = stat_type.strip_prefix("minecraft:").unwrap_or(stat_type);
        // `custom` counters live in `minecraft:custom_stat`; every other stat
        // type counts a block/item or an entity registry entry.
        let registry = match (type_path, tab) {
            ("custom", _) => "minecraft:custom_stat",
            (_, StatisticsTab::Mobs) => "minecraft:entity_type",
            _ => "minecraft:item",
        };
        let Some(subject) = table.registry_name(registry, stat_id) else {
            unresolved += 1;
            continue;
        };
        let (label_key, stat_type_key) = if type_path == "custom" {
            (format!("stat.{subject}"), String::new())
        } else if tab == StatisticsTab::Mobs {
            (format!("entity.{subject}"), format!("stat_type.{stat_type}"))
        } else if table.registry_id("minecraft:block", subject).is_some() {
            (
                format!("block.{subject}"),
                format!("stat_type.{stat_type}"),
            )
        } else {
            (format!("item.{subject}"), format!("stat_type.{stat_type}"))
        };
        rows.push(StatisticRow {
            stat_type_key,
            label_key,
            label: registry_fallback_label(subject),
            tab,
            value: i64::from(value),
        });
    }
    (rows, unresolved)
}
