// SPDX-License-Identifier: LGPL-3.0-or-later
//! Claims mirror state: the client-side view of claim cells, quotas and wire action lowering.

use super::*;

/// The dimension an unsynced/offline claims screen scopes itself to — the same
/// value [`ClaimsUiState::default`] starts on.
pub(in crate::window) const CLAIMS_DEFAULT_DIMENSION: &str = "minecraft:overworld";

/// Map one UI-emitted [`ClaimsUiAction`] to its C2S `megu:claims_v1` wire
/// payload (`None` for local-only [`ClaimsUiAction::Close`]).
pub(in crate::window) fn claims_ui_action_to_wire(action: &ClaimsUiAction) -> Option<ClaimsClientAction> {
    match action {
        ClaimsUiAction::ClaimChunk { cx, cz } => Some(ClaimsClientAction::ClaimChunk {
            cx: *cx,
            cz: *cz,
        }),
        ClaimsUiAction::UnclaimChunk { cx, cz } => Some(ClaimsClientAction::UnclaimChunk {
            cx: *cx,
            cz: *cz,
        }),
        ClaimsUiAction::SetPlayerPermission {
            player_uuid,
            permission,
            allowed,
        } => Some(ClaimsClientAction::SetPlayerPermission {
            player_uuid: player_uuid.clone(),
            permission_index: permission.index(),
            allowed: *allowed,
        }),
        ClaimsUiAction::RevokePlayer { player_uuid } => Some(ClaimsClientAction::RevokePlayer {
            player_uuid: player_uuid.clone(),
        }),
        ClaimsUiAction::Close => None,
    }
}

/// The quota/pricing half of a `megu:claims_v1` `UiMetadata` payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::window) struct ClaimsQuota {
    used: usize,
    max: usize,
    starter_free_chunks: usize,
    default_cost: ClaimCostPreview,
}

/// The claim state a `megu:claims_v1` S2C feed has delivered, mirrored on the
/// host.
///
/// [`ClaimsUiState`] only exists while the player has the screen open, but the
/// server pushes deltas as they happen: a claim the player's party made before
/// they ever pressed `M` must already be on the map when it opens. The host
/// therefore owns the mirror and the overlay is a projection of it —
/// [`Self::apply_to`] rebuilds the open screen after every applied message
/// instead of the screen holding a second, partial copy.
#[derive(Debug, Default)]
pub(in crate::window) struct ClaimsMirrorState {
    /// Dimension the synced cells belong to; empty until the first message.
    dimension: String,
    /// Highest `revision_to` applied for [`Self::dimension`].
    revision: u64,
    /// Synced cells keyed by absolute chunk; an absent key is unclaimed.
    chunks: BTreeMap<(i32, i32), ClaimChunkCell>,
    /// The server's authoritative quota and pricing, once it sent them.
    quota: Option<ClaimsQuota>,
    /// Known-player roster from `UiMetadata`, in the server's display order.
    roster: Vec<PlayerTrustEntry>,
}

impl ClaimsMirrorState {
    /// Apply one decoded S2C message. Returns `true` when the mirror changed.
    pub(in crate::window) fn apply(&mut self, message: &ClaimsS2cMessage, local_uuid: &str) -> bool {
        match message {
            ClaimsS2cMessage::ChunkBatch(batch) => self.apply_batch(batch, local_uuid),
            ClaimsS2cMessage::UiMetadata(metadata) => self.apply_metadata(metadata),
        }
    }

    /// Apply one `ChunkBatch`: a full snapshot (`revision_from == 0`) or a
    /// delta. Entries are strictly ascending on the wire, so they are applied
    /// in arrival order.
    ///
    /// A dimension change starts a fresh cell set — the previous dimension's
    /// claims are not unclaimed, they are simply not this dimension's.
    fn apply_batch(&mut self, batch: &ClaimsWireBatch, local_uuid: &str) -> bool {
        let fresh_dimension = self.dimension != batch.dimension;
        if fresh_dimension {
            self.chunks.clear();
            self.dimension = batch.dimension.clone();
        }
        if batch.revision_from == 0 {
            self.chunks.clear();
        }
        for entry in &batch.entries {
            match &entry.state {
                Some(cell) => {
                    let cell_state = claim_state_for_cell(cell, local_uuid, &self.roster);
                    self.chunks.insert(
                        (entry.cx, entry.cz),
                        ClaimChunkCell {
                            state: cell_state,
                            forceloaded: cell.forceloaded,
                            sub_claim: sub_claim_name(&cell.sub_claim),
                        },
                    );
                }
                None => {
                    self.chunks.remove(&(entry.cx, entry.cz));
                }
            }
        }
        self.revision = self.revision.max(batch.revision_to);
        true
    }

    /// Apply one `UiMetadata`: the authoritative quota, the next claim's price
    /// and the roster the Trusted Players tab edits.
    fn apply_metadata(&mut self, metadata: &ClaimsUiMetadata) -> bool {
        if self.dimension != metadata.dimension {
            self.chunks.clear();
            self.dimension = metadata.dimension.clone();
        }
        self.quota = Some(ClaimsQuota {
            used: usize::try_from(metadata.claims_used).unwrap_or(usize::MAX),
            max: usize::try_from(metadata.claims_max).unwrap_or(usize::MAX),
            starter_free_chunks: usize::try_from(metadata.starter_free_chunks)
                .unwrap_or(usize::MAX),
            default_cost: cost_preview_from_wire(metadata.default_cost),
        });
        self.roster = metadata
            .roster
            .iter()
            .map(|entry| {
                let mut trust = PlayerTrustEntry::new(&entry.uuid, &entry.name);
                trust.online = entry.online;
                trust.permissions = TrustPermissions::from_bitmask(entry.perm_bits);
                trust
            })
            .collect();
        true
    }

    /// Project the mirror onto the overlay: dimension, every synced cell, and
    /// the quota/roster when the server sent one.
    ///
    /// The cells are replaced wholesale rather than merged, so a claim the
    /// server revoked between two messages cannot survive on the map and the
    /// overlay can never disagree with the mirror.
    pub(in crate::window) fn apply_to(&self, claims: &mut ClaimsUiState) {
        if self.dimension.is_empty() {
            return;
        }
        claims.clear_dimension_chunks(self.dimension.clone());
        for ((cx, cz), cell) in &self.chunks {
            claims.apply_chunk_update(*cx, *cz, Some(cell.clone()));
        }
        if let Some(quota) = self.quota {
            claims.set_quota_and_roster(
                quota.used,
                quota.max,
                quota.starter_free_chunks,
                quota.default_cost,
                self.roster.clone(),
            );
        }
    }
}

/// The map state one `claims_v1` cell paints.
///
/// The wire names an owner, not a relationship: the local session's uuid turns
/// an owner into [`ChunkClaimState::OwnedBySelf`], a roster entry that grants
/// this player anything makes it [`ChunkClaimState::Trusted`], a server claim
/// is the unclaimable [`ChunkClaimState::SpawnProtected`], and everyone else is
/// [`ChunkClaimState::OwnedByOther`] with the display name the roster carries
/// (else the raw owner id, so an unresolved name is visible).
pub(in crate::window) fn claim_state_for_cell(
    cell: &ClaimsWireCell,
    local_uuid: &str,
    roster: &[PlayerTrustEntry],
) -> ChunkClaimState {
    match cell.owner_kind {
        WireOwnerKind::Server => ChunkClaimState::SpawnProtected,
        WireOwnerKind::Player | WireOwnerKind::Expired => {
            if !local_uuid.is_empty() && cell.owner_id == local_uuid {
                return ChunkClaimState::OwnedBySelf;
            }
            let entry = roster.iter().find(|entry| entry.uuid == cell.owner_id);
            if cell.owner_kind == WireOwnerKind::Player
                && entry.is_some_and(|entry| entry.permissions.any())
            {
                return ChunkClaimState::Trusted;
            }
            let name = entry
                .map(|entry| entry.name.clone())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| cell.owner_id.clone());
            ChunkClaimState::OwnedByOther(name)
        }
    }
}

/// `sub_claim` in the overlay's shape: the base sub-claim is unnamed on screen.
pub(in crate::window) fn sub_claim_name(sub_claim: &str) -> Option<String> {
    (!sub_claim.is_empty() && sub_claim != "main").then(|| sub_claim.to_owned())
}

/// The wire cost preview as the screen's rendering shape.
pub(in crate::window) fn cost_preview_from_wire(cost: WireCostPreview) -> ClaimCostPreview {
    match cost {
        WireCostPreview::Free => ClaimCostPreview::Free,
        WireCostPreview::Points(points) => ClaimCostPreview::Points(points),
        WireCostPreview::XpLevels(levels) => ClaimCostPreview::XpLevels(levels),
    }
}

impl GpuApp {
    pub(in crate::window) fn open_or_toggle_claims_ui(&mut self) -> bool {
        let (dim, center) = match &self.live {
            Some(live) => {
                let dim = live.current_dimension_id();
                let feet = live.pose.map(|p| p.feet).unwrap_or([
                    f64::from(self.camera.position[0]),
                    f64::from(self.camera.position[1]),
                    f64::from(self.camera.position[2]),
                ]);
                (
                    dim,
                    ((feet[0].floor() as i32) >> 4, (feet[2].floor() as i32) >> 4),
                )
            }
            None => (
                if self.claims_mirror.dimension.is_empty() {
                    CLAIMS_DEFAULT_DIMENSION.to_owned()
                } else {
                    self.claims_mirror.dimension.clone()
                },
                (
                    (self.camera.position[0].floor() as i32) >> 4,
                    (self.camera.position[2].floor() as i32) >> 4,
                ),
            ),
        };
        let opened = self.ui.toggle_claims_ui(&dim, center);
        if opened {
            if let Some(claims) = self.ui.claims_ui.as_mut() {
                self.claims_mirror.apply_to(claims);
                claims.set_center(center.0, center.1);
            }
            self.set_cursor_grab(false);
            if let Some(live) = &self.live {
                let _ = live.send_claims_action(ClaimsClientAction::RequestSync);
            }
        } else {
            self.maybe_regrab();
        }
        opened
    }
}
