// SPDX-License-Identifier: LGPL-3.0-or-later
// Thin host shim over `megu_server_net::voice_bridge`: wires the process-wide
// `server_stores_root().voice_bridge_cell`, `os_fill_random`, and
// `client_snapshot()`.

pub(crate) use super::*;
pub(crate) use megu_server_net::voice_bridge::*;

pub(crate) fn voice_bridge_cell() -> &'static Mutex<Option<VoiceServerBridge>> {
    &server_stores_root().voice_bridge_cell
}

pub(crate) fn voice_bridge_boot() {
    voice_bridge_boot_into(voice_bridge_cell());
}

pub(crate) fn voice_bridge_on_player_join(
    uuid: [u8; 16],
    dim: DimId,
    pos: (f64, f64, f64),
) -> Option<Vec<u8>> {
    voice_bridge_on_player_join_into(voice_bridge_cell(), uuid, dim, pos, os_fill_random)
}

pub(crate) fn voice_bridge_on_player_leave(uuid: [u8; 16]) {
    voice_bridge_on_player_leave_into(voice_bridge_cell(), uuid);
}

pub(crate) fn voice_bridge_tick() {
    voice_bridge_tick_into(voice_bridge_cell(), || {
        client_snapshot()
            .iter()
            .map(|client| {
                let dim = *client.dim_guard();
                let pos = *client.pos_guard();
                (client.uuid, dim, (pos.0, pos.1, pos.2))
            })
            .collect()
    });
}

pub(crate) fn voice_bridge_shutdown() {
    voice_bridge_shutdown_into(voice_bridge_cell());
}
