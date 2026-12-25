// SPDX-License-Identifier: LGPL-3.0-or-later
//! Mod sync manifests, custom channels and mod translations.

use super::*;

/// `megu:mod_sync_v1` (`MSY1`) channel shared with the integrated server.
pub const CHANNEL_MOD_SYNC_V1: &str = proto_mod_wire::MOD_SYNC_CHANNEL;

pub(in crate::live_session) const MSH1_MAGIC: &[u8; 4] = b"MSH1";

/// One validated entry in a server `MSY1` manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveModSyncEntry {
    pub mod_id: String,
    pub file_name: String,
    pub download_url: String,
    pub sha256_hex: String,
    pub size_bytes: u64,
}

/// Structured client/server mod-profile mismatch. All vectors are stable in
/// wire order (`removed` sorted) so UI and tests never need prose parsing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveModSyncDiff {
    pub unchanged: Vec<LiveModSyncEntry>,
    pub added: Vec<LiveModSyncEntry>,
    pub updated: Vec<LiveModSyncEntry>,
    pub removed: Vec<String>,
}

impl LiveModSyncDiff {
    pub fn matches(&self) -> bool {
        self.added.is_empty() && self.updated.is_empty() && self.removed.is_empty()
    }
}

/// Decode and validate the bounded `MSY1` manifest format through the
/// canonical wire codec, then apply this client's trusted-CDN download policy.
pub fn decode_msy1_manifest(bytes: &[u8]) -> Result<Vec<LiveModSyncEntry>, String> {
    let manifest = proto_mod_wire::decode_msy1_manifest(bytes)?;
    let mut entries = Vec::with_capacity(manifest.entries.len());
    for entry in manifest.entries {
        proto_mod_wire::validate_msy1_canonical_download_url(&entry.download_url)
            .map_err(|_| "unsafe MSY1 download URL".to_owned())?;
        entries.push(LiveModSyncEntry {
            mod_id: entry.mod_id,
            file_name: entry.file_name,
            download_url: entry.download_url,
            sha256_hex: entry.sha256_hex,
            size_bytes: entry.size_bytes,
        });
    }
    Ok(entries)
}

pub(in crate::live_session) fn infer_mod_id_from_file_name(file_name: &str) -> String {
    file_name
        .trim_end_matches(".jar")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// Inventory the local `mods/` directory in the same content-addressed shape
/// as the wire manifest. Oversized/unreadable jars are skipped rather than
/// being allowed to masquerade as a match.
pub fn scan_local_mod_sync_inventory(game_dir: &std::path::Path) -> Vec<LiveModSyncEntry> {
    let mods_dir = game_dir.join("mods");
    let mut files = Vec::new();
    if let Ok(read_dir) = std::fs::read_dir(mods_dir) {
        for entry in read_dir.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "jar") && path.is_file() {
                files.push(path);
            }
        }
    }
    files.sort();
    let mut out = Vec::new();
    for path in files.into_iter().take(proto_mod_wire::MAX_MSY1_MODS) {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.len() == 0 || meta.len() > proto_mod_wire::MAX_MSY1_JAR_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        out.push(LiveModSyncEntry {
            mod_id: infer_mod_id_from_file_name(file_name),
            file_name: file_name.to_owned(),
            download_url: String::new(),
            sha256_hex: megu_core::crypto::sha256_hex(&bytes),
            size_bytes: bytes.len() as u64,
        });
    }
    out
}

/// Content-aware manifest diff: exact file hash matches are unchanged, same
/// mod-id/file-name with different bytes is an update, unmatched server rows
/// are additions and unmatched local filenames are removals.
pub fn compute_live_mod_sync_diff(
    local_entries: &[LiveModSyncEntry],
    server_entries: &[LiveModSyncEntry],
) -> LiveModSyncDiff {
    let mut diff = LiveModSyncDiff::default();
    for server in server_entries {
        if local_entries.iter().any(|local| {
            local.file_name == server.file_name && local.sha256_hex == server.sha256_hex
        }) {
            diff.unchanged.push(server.clone());
        } else if local_entries
            .iter()
            .any(|local| local.mod_id == server.mod_id || local.file_name == server.file_name)
        {
            diff.updated.push(server.clone());
        } else {
            diff.added.push(server.clone());
        }
    }
    let mut removed: Vec<String> = local_entries
        .iter()
        .filter(|local| {
            !server_entries
                .iter()
                .any(|server| server.file_name == local.file_name || server.mod_id == local.mod_id)
        })
        .map(|entry| entry.file_name.clone())
        .collect();
    removed.sort();
    removed.dedup();
    diff.removed = removed;
    diff
}

/// Canonical manifest root hash used by the 36-byte `MSH1` fast-path probe.
pub fn live_mod_sync_root_hash(entries: &[LiveModSyncEntry]) -> [u8; 32] {
    let mut rows: Vec<_> = entries
        .iter()
        .map(|entry| {
            (
                &entry.mod_id,
                &entry.file_name,
                entry.size_bytes,
                entry.sha256_hex.to_ascii_lowercase(),
            )
        })
        .collect();
    rows.sort();
    let mut hasher = megu_core::crypto::Sha256::new();
    hasher.update(&(rows.len() as u32).to_be_bytes());
    for (mod_id, file_name, size, digest) in rows {
        for field in [mod_id.as_bytes(), file_name.as_bytes()] {
            hasher.update(&(field.len() as u64).to_be_bytes());
            hasher.update(field);
        }
        hasher.update(&size.to_be_bytes());
        hasher.update(&(digest.len() as u64).to_be_bytes());
        hasher.update(digest.as_bytes());
    }
    hasher.finalize()
}

pub(in crate::live_session) fn encode_msh1_probe(root: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(36);
    out.extend_from_slice(MSH1_MAGIC);
    out.extend_from_slice(root);
    out
}

impl LiveSession {
    /// Push the active UI locale (`settings.locale.code()`) into the
    /// session so mod display names resolve in the player's language.
    /// A change marks the translation table stale; the next lookup
    /// reloads it for the new locale.
    pub fn set_ui_locale(&mut self, locale: &str) {
        let normalized = locale.trim().replace('-', "_").to_ascii_lowercase();
        if normalized.is_empty() || normalized == self.ui_locale {
            return;
        }
        self.ui_locale = normalized;
        self.mod_translations = None;
        self.auto_translation_overlay = None;
    }

    /// Lazily load `ModTranslationTable` for `ui_locale` from the session
    /// `game_dir`'s mod JARs (bounded: `MAX_ARCHIVES`/`MAX_LANG_BYTES`
    /// inside the loader). Skips silently when no `game_dir` is set.
    pub(in crate::live_session) fn ensure_mod_translations(&mut self) {
        if self
            .mod_translations
            .as_ref()
            .is_some_and(|table| table.locale() == self.ui_locale)
        {
            return;
        }
        let Some(game_dir) = self.session_paths.game_dir.clone() else {
            return;
        };
        let mut report = ModMetaReport::default();
        let table = ModTranslationTable::load(&game_dir, &self.ui_locale, &mut report);
        for warning in report.warnings {
            eprintln!("megu-client mod meta: {warning}");
        }
        let pack_enabled = configured_resource_pack_entries(&game_dir)
            .iter()
            .any(|pack| pack == crate::mod_translator::AUTO_TRANSLATION_PACK_DIR);
        let pack_root = self
            .session_paths
            .resource_pack_dir
            .clone()
            .unwrap_or_else(|| game_dir.join("resourcepacks"));
        self.auto_translation_overlay = if pack_enabled && self.ui_locale == "ja_jp" {
            crate::mod_translator::load_auto_translation_pack_ja_jp(&pack_root).ok()
        } else {
            None
        };
        self.mod_translations = Some(table);
    }

    /// Consume a server `MSY1` manifest into a typed content diff. Exact
    /// matches emit the bounded `MSH1` root probe once per root; mismatches
    /// stay structured for the window's consent/recovery UI.
    pub(in crate::live_session) fn apply_mod_sync_manifest(&mut self, payload: &[u8]) {
        if let Ok(manifest) = mod_adapter_core::mod_sync::decode_sync_manifest(payload) {
            let _approval_plan = mod_adapter_core::mod_sync::build_sync_approval_plan(
                "live-server",
                &manifest,
                &[],
                &[],
            );
        }
        let entries = match decode_msy1_manifest(payload) {
            Ok(entries) => entries,
            Err(_) => {
                self.mod_sync_rejected += 1;
                return;
            }
        };
        let local = self
            .session_paths
            .game_dir
            .as_deref()
            .map(scan_local_mod_sync_inventory)
            .unwrap_or_default();
        let diff = compute_live_mod_sync_diff(&local, &entries);
        if diff.matches() {
            let root = live_mod_sync_root_hash(&entries);
            if self.mod_sync_ack_root != Some(root)
                && self.send_cmd(WorkerCommand::SendCustomPayload {
                    channel: CHANNEL_MOD_SYNC_V1.to_owned(),
                    payload: encode_msh1_probe(&root),
                })
            {
                self.mod_sync_ack_root = Some(root);
            }
        } else {
            self.mod_sync_ack_root = None;
        }
        self.mod_sync_diff = Some(diff);
    }

    /// Deterministic integration-test hook for custom-channel consumers.
    /// Production traffic still enters through the worker/event path; this
    /// wrapper simply avoids duplicating the channel dispatch table.
    #[doc(hidden)]
    pub fn ingest_custom_channel_payload_for_test(&mut self, channel: &str, payload: &[u8]) {
        let _ = self.apply_custom(ClientCustomChannelEvent::Unknown {
            channel: channel.to_owned(),
            payload: payload.to_vec(),
        });
    }

    pub(in crate::live_session) fn apply_custom(
        &mut self,
        channel: ClientCustomChannelEvent,
    ) -> Result<(), String> {
        match channel {
            ClientCustomChannelEvent::Magic(sync) => self.magic = magic_hud_from_sync(&sync),
            ClientCustomChannelEvent::Vfx(payload) => {
                match self.vfx.ingest_vfx1_payload(&payload) {
                    Ok(admitted) => self.vfx_admitted += admitted as u64,
                    Err(_) => self.vfx_rejected += 1,
                }
            }
            ClientCustomChannelEvent::Anim(payload) => {
                self.animation_packets += 1;
                if self.world.ingest_anm1_payload(&payload).is_err() {
                    self.animation_rejected += 1;
                }
            }
            ClientCustomChannelEvent::Motion(trigger) => {
                self.motion_packets += 1;
                self.motion = Some(trigger);
            }
            ClientCustomChannelEvent::Season(sync) => self.apply_season_sync(&sync),
            ClientCustomChannelEvent::Unknown { channel, payload }
                if matches!(
                    channel.as_str(),
                    CHANNEL_CREATE_KINETIC_SYNC | CHANNEL_CREATE_KINETIC_UPDATE
                ) =>
            {
                self.ingest_kinetic_payload(&payload);
            }
            ClientCustomChannelEvent::Unknown { channel, payload }
                if channel.as_str() == CHANNEL_MOD_SYNC_V1 =>
            {
                self.apply_mod_sync_manifest(&payload);
            }
            ClientCustomChannelEvent::Unknown { channel, payload }
                if channel.as_str() == CHANNEL_MOD_REGISTRY_SYNC =>
            {
                let _core_frame =
                    mod_adapter_core::live_registry_bridge::decode_registry_sync_frame(&payload);
                match decode_mrs1_frame(&payload) {
                    Ok(registry) => self.install_mrs1_dynamic_registry(registry),
                    Err(_) => self.mod_registry_rejected += 1,
                }
            }
            ClientCustomChannelEvent::Unknown { channel, payload }
                if channel.as_str() == SUBWORLD_SYNC_CHANNEL =>
            {
                if payload.get(..4) == Some(PORTAL_LINK_MAGIC.as_slice()) {
                    // The server carries the authoritative PLK1 table on this
                    // existing subworld channel, distinguished from SW6D by
                    // magic. A corrupt table is rejected wholesale by the
                    // decoder and leaves the last valid table installed.
                    if self.apply_portal_links_payload(&payload).is_err() {
                        self.portal_link_frames_rejected =
                            self.portal_link_frames_rejected.saturating_add(1);
                    }
                } else if let Ok(frame) = decode_sync_frame_detailed(&payload) {
                    // A real wire record supersedes a client-synthesized mirror
                    // at the same dimension-scoped key. Remove that render-only
                    // entry before the bank evaluates the record: otherwise a
                    // pose-only delta could accidentally become authoritative
                    // merely because the mirror happened to occupy the key.
                    for record in &frame.records {
                        let mirror_key = (record.subworld_id, record.dimension_id);
                        if self.portal_mirror_keys.remove(&mirror_key) {
                            self.remove_network_subworld_scoped(
                                record.subworld_id,
                                record.dimension_id,
                            );
                        }
                    }
                    self.note_subworld_portal_body_facts(&frame);
                    // The routed record stream reveals which raw dimension
                    // slot this viewer renders. Only a single-dimension
                    // frame is unambiguous; a mixed frame leaves the hint
                    // untouched rather than guessing from record order.
                    if let [first, rest @ ..] = frame.records.as_slice() {
                        if rest
                            .iter()
                            .all(|record| record.dimension_id == first.dimension_id)
                        {
                            self.last_sw6d_record_dim = Some(first.dimension_id);
                        }
                    }
                    self.subworlds.apply_sync_frame_detailed(&frame);
                    self.prune_subworld_portal_body_facts();
                    // Legacy v1 snapshots have no dimension field; their rows
                    // are dimension zero by contract. `apply_sync_frame_detailed`
                    // cannot infer that scope from an empty row set, so the session
                    // ingest path reconciles the empty legacy baseline here.
                    if payload.len() == 7
                        && payload.starts_with(&SUBWORLD_SYNC_MAGIC)
                        && payload.get(4) == Some(&1)
                        && frame.records.is_empty()
                    {
                        let stale: Vec<u64> = self
                            .subworlds
                            .entries()
                            .filter(|entry| {
                                matches!(entry.owner, SubworldOwner::Network { dim_id: 0, .. })
                            })
                            .map(|entry| entry.id)
                            .collect();
                        for id in stale {
                            // If a client-local contraption reuses the same id,
                            // preserve it rather than deleting the wrong owner;
                            // such a collision cannot be represented through the
                            // legacy unscoped `remove` API.
                            if self.subworlds.get(id).is_some_and(|entry| {
                                matches!(entry.owner, SubworldOwner::Network { dim_id: 0, .. })
                            }) {
                                self.subworlds.remove(id);
                            }
                        }
                        self.prune_subworld_portal_body_facts();
                    }
                    self.subworld_sync_received_at = Some(Instant::now());
                    self.player_subworld_id = frame
                        .records
                        .iter()
                        .find(|pose| pose.flags & SUBWORLD_POSE_PLAYER_ABOARD != 0)
                        .map(|pose| pose.subworld_id);
                    self.refresh_portal_straddling_entries();
                }
            }
            ClientCustomChannelEvent::Unknown { channel, payload }
                if channel.as_str() == SEAMLESS_PORTAL_CHANNEL =>
            {
                const SEAMLESS_PORTAL_FRAME_CAP: usize = 16;
                if self.seamless_portal_frames.len() >= SEAMLESS_PORTAL_FRAME_CAP {
                    self.seamless_portal_frames.pop_front();
                }
                self.seamless_portal_frames.push_back(payload);
            }
            ClientCustomChannelEvent::Unknown { channel, payload }
                if channel.as_str() == megu_ui::gui_bridge::DYNAMIC_MENU_OPEN_CHANNEL =>
            {
                const MOD_MENU_FRAME_CAP: usize = 16;
                if self.mod_menu_frames.len() >= MOD_MENU_FRAME_CAP {
                    self.mod_menu_frames.pop_front();
                    self.mod_menu_frames_dropped = self.mod_menu_frames_dropped.saturating_add(1);
                }
                self.mod_menu_frames.push_back(payload);
            }
            ClientCustomChannelEvent::Unknown { channel, payload }
                if channel.as_str() == MEDIA_CHANNEL =>
            {
                self.apply_media_frame(&payload);
            }
            ClientCustomChannelEvent::Unknown { channel, payload }
                if channel.as_str() == GUI_BRIDGE_CHANNEL =>
            {
                // Tier-2 mod GUI widget batch (`GGB1`): decode once here so a
                // malformed frame is counted instead of reaching the draw
                // list, and the window installs the newest batch on its next
                // frame (`take_gui_bridge_batch`).
                match megu_ui::gui_bridge::decode_batch(&payload) {
                    Ok(batch) => self.gui_bridge_batch = Some(batch),
                    Err(_) => {
                        self.gui_bridge_frames_rejected =
                            self.gui_bridge_frames_rejected.saturating_add(1)
                    }
                }
            }
            ClientCustomChannelEvent::Unknown { channel, payload }
                if channel.as_str() == megu_proto::mod_wire::MOD_MANIFEST_CHANNEL =>
            {
                if megu_proto::mod_wire::decode_mod_manifest(&payload).is_ok() {
                    self.custom_payload_inbox.accept(&channel, &payload);
                }
            }
            ClientCustomChannelEvent::Unknown { channel, payload }
                if channel.as_str() == "megu:lod_v1" =>
            {
                // A `LOD1` frame is a decoded column summary, not opaque mod
                // bytes: decode it once here so the distant-LOD store gets a
                // typed `LodFrame` per chunk (newest wins) and a malformed
                // frame is counted instead of reaching the generic inbox.
                match megu_client::lod::decode_lod_v1(&payload) {
                    Ok(frame) => {
                        self.lod_frames_accepted = self.lod_frames_accepted.saturating_add(1);
                        let key = (frame.cx, frame.cz);
                        if self.lod_server_columns.len() >= MAX_LOD_SERVER_COLUMNS
                            && !self.lod_server_columns.contains_key(&key)
                        {
                            self.lod_frames_dropped = self.lod_frames_dropped.saturating_add(1);
                        } else {
                            self.lod_server_columns.insert(key, frame);
                        }
                        self.custom_payload_inbox.accept(&channel, &payload);
                    }
                    Err(_) => {
                        self.lod_frames_rejected = self.lod_frames_rejected.saturating_add(1);
                    }
                }
            }
            ClientCustomChannelEvent::Unknown { channel, payload }
                if channel.as_str() == CHANNEL_MEGU_CLAIMS_V1 =>
            {
                // `megu:claims_v1` is decoded here, before the generic inbox:
                // a claim batch is a typed frame with a bounded codec, and the
                // claim screen consumes decoded messages
                // (`drain_claims_s2c`), not raw bytes. A frame that fails the
                // codec is counted instead of reaching the UI, and a decodable
                // one is proof the peer speaks the channel even if it never
                // registered it.
                match decode_claims_s2c(&payload) {
                    Ok(message) => {
                        self.claims_server_announced = true;
                        let mut queue = self.claims_s2c_queue.borrow_mut();
                        while queue.len() >= CLAIMS_S2C_QUEUE_CAP {
                            queue.pop_front();
                        }
                        queue.push_back(message);
                    }
                    Err(_) => {
                        self.claims_s2c_frames_rejected =
                            self.claims_s2c_frames_rejected.saturating_add(1);
                    }
                }
            }
            ClientCustomChannelEvent::Unknown { channel, payload }
                if channel.as_str() == VOICE_CONFIG_CHANNEL =>
            {
                // `megu:voice_v1` carries the server's `VCFG` relay notice, a
                // typed frame with an exact-length codec, so it is decoded here
                // before the generic inbox: the window builds a `VCR1` client
                // from the decoded notice (`voice_config`), never from raw
                // bytes. A malformed frame is counted and leaves any previous
                // notice untouched — fail closed, because a half-read port or
                // secret would open a socket to the wrong relay.
                match decode_voice_config(&payload) {
                    Ok(notice) => self.voice_config = Some(notice),
                    Err(_) => {
                        self.voice_config_frames_rejected =
                            self.voice_config_frames_rejected.saturating_add(1);
                    }
                }
            }
            ClientCustomChannelEvent::Unknown { channel, payload }
                if matches!(
                    channel.as_str(),
                    "megu:accessory_v1" | megu_proto::chunk_hash_sync::CHUNK_HASH_SYNC_CHANNEL
                ) =>
            {
                self.custom_payload_inbox.accept(&channel, &payload);
            }
            ClientCustomChannelEvent::Unknown { channel, payload } => {
                // Generic mod channel (any valid `namespace:path` resource
                // location outside megu's typed family): validate, track
                // `minecraft:register`/`unregister` and queue the frame so a
                // mod consumer can drain it. Previously this arm discarded
                // everything outside the hardcoded channel list.
                //
                // `minecraft:register` reaches this arm for the **play** phase
                // only: the configuration phase's `custom_payload` frames are
                // consumed by `megu_client::protocol`'s config loop, which
                // keeps `minecraft:brand` and drops the rest. A server that
                // advertises only during configuration therefore reads as
                // "did not advertise"; [`Self::server_supports_claims`] falls
                // back to the first decodable claim frame for exactly that
                // reason.
                self.custom_payload_inbox.accept(&channel, &payload);
            }
        }
        Ok(())
    }

    /// Drain queued `megu:mod_menu_open_v1` (`DMO1`) channel payloads in
    /// arrival order; the window decodes each into a runtime container screen
    /// (`decode_dynamic_menu_open` → `ContainerScreenState::from_dynamic_schema`)
    /// and keeps its `DataSlot` bars live through `apply_dynamic_data_slot`.
    ///
    /// trademark-hygiene:allow Megu's own DMO1 container-screen frame name
    pub fn drain_mod_menu_frames(&mut self) -> Vec<Vec<u8>> {
        self.mod_menu_frames.drain(..).collect()
    }

    /// Take the newest decoded `megu:gui_v1` (`GGB1`) Tier-2 mod GUI batch;
    /// the window installs it with `GpuApp::set_gui_bridge_batch`, whose HUD
    /// pass lowers the ops into the mod-overlay layer. `None` while no mod
    /// has published a batch — the vanilla path then never touches the
    /// layer's draw list.
    pub fn take_gui_bridge_batch(&mut self) -> Option<megu_ui::gui_bridge::GuiBridgeBatch> {
        self.gui_bridge_batch.take()
    }
}
