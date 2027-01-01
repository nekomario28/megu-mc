// SPDX-License-Identifier: LGPL-3.0-or-later
//! Server channel registration, claims and voice-relay negotiation.

use super::*;

/// Retained `megu:claims_v1` S2C messages. The claim screen only ever needs
/// the newest revision's batch plus its metadata; a deeper history would hold
/// memory for a UI that never reads it.
pub(in crate::live_session) const CLAIMS_S2C_QUEUE_CAP: usize = 16;

/// The Megu channels this client speaks, advertised to the server as one
/// `minecraft:register` payload when play begins.
///
/// Vanilla's channel-negotiation packet is a NUL-separated channel list; the
/// server records it in its `ChannelRegistry` so a Megu server knows the peer
/// can decode `megu:*` frames instead of falling back to vanilla-only
/// behaviour. These are Megu's own protocol identifiers (not vanilla content),
/// and the receive arms in [`LiveSession::apply_custom`] are their readers.
pub(in crate::live_session) const MEGU_CLIENT_CHANNELS: [&str; 4] = [
    CHANNEL_MEGU_CLAIMS_V1,
    SEAMLESS_PORTAL_CHANNEL,
    "megu:lod_v1",
    megu_proto::chunk_hash_sync::CHUNK_HASH_SYNC_CHANNEL,
];

/// `minecraft:register` — the clientbound/login channel-negotiation channel
/// whose payload is the peer's NUL-separated channel list.
pub(in crate::live_session) const CHANNEL_MINECRAFT_REGISTER: &str = "minecraft:register";

impl LiveSession {
    /// Drain the decoded `megu:claims_v1` S2C messages in arrival order.
    ///
    /// The claim screen applies each one to `megu_ui::claims_ui::ClaimsUiState`
    /// (`ChunkBatch` → `apply_chunk_update` per cell, `UiMetadata` →
    /// `set_quota_and_roster`); the session keeps only the decode, the queue
    /// and the channel negotiation, so the UI owns the grid.
    pub fn drain_claims_s2c(&self) -> Vec<ClaimsS2cMessage> {
        self.claims_s2c_queue.borrow_mut().drain(..).collect()
    }

    /// Send one claim GUI gesture to the server as a `megu:claims_v1` C2S
    /// payload. `false` when the action cannot be encoded or the bounded
    /// worker queue is full (the UI then leaves its optimistic state alone).
    pub fn send_claims_action(&self, action: ClaimsClientAction) -> bool {
        let Ok(payload) = encode_claims_c2s(&action) else {
            return false;
        };
        self.send_cmd(WorkerCommand::SendCustomPayload {
            channel: CHANNEL_MEGU_CLAIMS_V1.to_owned(),
            payload,
        })
    }

    /// `true` when the connected server speaks `megu:claims_v1` — either it
    /// advertised the channel through `minecraft:register`, or it already sent
    /// a decodable claim frame.
    pub fn server_supports_claims(&self) -> bool {
        self.claims_server_announced
            || self
                .custom_payload_inbox
                .is_registered(CHANNEL_MEGU_CLAIMS_V1)
    }

    /// `true` when the connected server advertised
    /// `megu:portal_seamless_v1` — the gate for offering the seamless portal
    /// curve instead of the vanilla loading screen.
    pub fn server_supports_seamless_portals(&self) -> bool {
        self.custom_payload_inbox
            .is_registered(SEAMLESS_PORTAL_CHANNEL)
    }

    /// `true` when the connected server negotiated opt-in `MGP2` (`megu:chunk_diff_v2`).
    pub fn server_supports_mgp2(&self) -> bool {
        self.custom_payload_inbox
            .is_registered(megu_proto::mgp2_negotiation::MGP2_CHANNEL_CHUNK_DIFF)
    }

    /// Every `megu:` channel the server registered, in id order — the
    /// capability list the settings screen shows.
    ///
    /// `CustomPayloadInbox` is the single owner of `minecraft:register` /
    /// `unregister` bookkeeping, so this reads that set instead of mirroring it.
    pub fn server_megu_channels(&self) -> Vec<String> {
        self.custom_payload_inbox
            .registered_channels()
            .filter(|channel| channel.starts_with("megu:"))
            .map(str::to_owned)
            .collect()
    }

    /// Send the `minecraft:register` payload that advertises
    /// [`MEGU_CLIENT_CHANNELS`] to the server.
    ///
    /// Vanilla's channel negotiation: the payload is the NUL-separated channel
    /// list, sent once when play begins so a Megu server switches on the
    /// `megu:*` lanes for this peer instead of treating it as a stock client.
    pub(in crate::live_session) fn flush_channel_registration(&self) {
        let mut payload = Vec::new();
        for channel in MEGU_CLIENT_CHANNELS {
            payload.extend_from_slice(channel.as_bytes());
            payload.push(0);
        }
        let mgp2_opt_in = std::env::var("MEGU_MGP2")
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "on"))
            .unwrap_or(false);
        if mgp2_opt_in {
            for ch in megu_proto::mgp2_negotiation::MGP2_ALL_CHANNELS {
                payload.extend_from_slice(ch.as_bytes());
                payload.push(0);
            }
        }
        let _ = self.send_cmd(WorkerCommand::SendCustomPayload {
            channel: CHANNEL_MINECRAFT_REGISTER.to_owned(),
            payload,
        });
        if mgp2_opt_in {
            self.send_mgp2_hello([0u8; 8]);
        }
    }

    /// Send an opt-in `MGP2` capability hello (`WireEnvelope`) on `megu:chunk_diff_v2`.
    pub fn send_mgp2_hello(&self, worldgen_epoch_hash: [u8; 8]) -> bool {
        let Ok(hello) = megu_proto::mgp2_negotiation::encode_mgp2_hello(
            megu_proto::mgp2_negotiation::MGP2_HELLO_SPEC.schema_version,
            megu_proto::mgp2_negotiation::Mgp2Features::ALL,
            worldgen_epoch_hash,
        ) else {
            return false;
        };
        self.send_cmd(WorkerCommand::SendCustomPayload {
            channel: megu_proto::mgp2_negotiation::MGP2_CHANNEL_CHUNK_DIFF.to_owned(),
            payload: hello,
        })
    }
}
