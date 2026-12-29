// SPDX-License-Identifier: LGPL-3.0-or-later
// Extracted into `megu_server_net::server_ops`; keep the host config-packet
// wire layout cross-check test here.
pub(crate) use megu_server_net::server_ops::*;

#[cfg(test)]
mod server_ops_host_wire_tests {
    use super::*;
    use crate::{config_registry_header, registry_wire_entries};

    #[test]
    fn p7a_parity_registry_data_0x07_dynamic_builder_matches_wire_layout() {
        let packet = encode_registry_data_0x07(
            "minecraft:chat_type",
            &[
                ("minecraft:chat".into(), Some(vec![0x0a, 0x00])),
                ("minecraft:emote_command".into(), None),
            ],
        );
        let (name, body) = config_registry_header(&packet).unwrap();
        assert_eq!(name, "minecraft:chat_type");
        let entries = registry_wire_entries(body).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].0, "minecraft:chat");
        assert_eq!(entries[0].1, [1, 0x0a, 0x00]);
        assert_eq!(entries[1].0, "minecraft:emote_command");
        assert_eq!(entries[1].1, [0]);
        let empty = encode_registry_data_0x07("minecraft:jukebox_song", &[]);
        let (name, body) = config_registry_header(&empty).unwrap();
        assert_eq!(name, "minecraft:jukebox_song");
        assert_eq!(registry_wire_entries(body), Some(vec![]));
    }
}
