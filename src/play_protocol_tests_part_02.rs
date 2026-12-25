// SPDX-License-Identifier: LGPL-3.0-or-later

#[cfg(test)]
mod config_client_information_tests {
    use super::*;

    /// One configuration `0x00` body in vanilla field order: `str locale`,
    /// `u8 viewDistance`, `V chatVisibility`, `bool colors`, `u8 skinParts`,
    /// `V mainHand`, `bool textFiltering`, `bool allowsListing`.
    #[allow(clippy::too_many_arguments)]
    fn body(
        locale: &str,
        view: i8,
        chat: i64,
        colors: bool,
        skin: u8,
        hand: i64,
        filtering: bool,
        listing: bool,
    ) -> Vec<u8> {
        let mut p = Vec::new();
        write_varint(&mut p, locale.len() as i64);
        p.extend_from_slice(locale.as_bytes());
        p.push(view as u8);
        write_varint(&mut p, chat);
        p.push(u8::from(colors));
        p.push(skin);
        write_varint(&mut p, hand);
        p.push(u8::from(filtering));
        p.push(u8::from(listing));
        p
    }

    /// `ConfigLink` keeps the whole announced record, and the seed installs it in
    /// the play-phase store under this connection's entity id — the two halves of
    /// "a client that joined with chat HIDDEN is honoured from tick 0".
    #[test]
    fn configuration_client_information_is_carried_into_the_play_store() {
        let mut link = ConfigLink::new(8);
        assert!(link.client_information.is_none(), "nothing announced yet");
        let wire = body("ja_jp", 12, 2, false, 0x45, 0, true, false);
        assert_eq!(record_config_client_information(&mut link, &wire), Some(12));
        assert_eq!(link.client_view, 12);
        let record = link
            .client_information
            .clone()
            .expect("the full record is stored next to the view distance");
        assert_eq!(record.locale, "ja_jp");
        assert_eq!(record.view_distance, 12);
        assert_eq!(record.chat_visibility, ChatVisibility::Hidden);
        assert!(!record.chat_colors);
        assert_eq!(record.model_customisation, 0x45);
        assert_eq!(record.main_hand, MainHand::Left);
        assert!(record.enable_text_filtering);
        assert!(!record.allows_listing);

        link.seed_play_client_information(947_001);
        let stored = client_information_table()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&947_001)
            .cloned();
        assert_eq!(stored.as_ref(), Some(&record));
        forget_client_information(947_001);
        assert!(client_information_table()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&947_001)
            .is_none());

        // A body the validator rejects stores nothing and is not silently
        // accepted: the caller disconnects.
        let mut rejected = ConfigLink::new(8);
        let bad = body("en_us", 8, 3, true, 0x7f, 1, false, true);
        assert_eq!(record_config_client_information(&mut rejected, &bad), None);
        assert!(rejected.client_information.is_none());
        assert_eq!(rejected.client_view, 8, "the previous view distance stands");

        // A link that never announced seeds nothing.
        ConfigLink::new(8).seed_play_client_information(947_002);
        assert!(client_information_table()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&947_002)
            .is_none());
    }
}

