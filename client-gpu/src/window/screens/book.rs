// SPDX-License-Identifier: LGPL-3.0-or-later
//! Book editing/viewing screens and lectern/writable/written book flows.

use super::*;

/// Convert the window-0 inventory hotbar menu slot to `edit_book`'s
/// Protocol 767 hotbar index.
pub fn book_hotbar_slot(menu_slot: i16) -> Option<i32> {
    (36..=44)
        .contains(&menu_slot)
        .then(|| i32::from(menu_slot - 36))
}

impl GpuApp {
    #[doc(hidden)]
    pub fn book_editor_state_for_test(
        &self,
    ) -> Option<&megu_ui::gameplay_screens::BookEditorState> {
        self.book_editor.as_ref()
    }

    /// Open an editor from a server open-book event adapter. The editor
    /// remains owned by the window and saves through the live session.
    pub fn open_book_editor(&mut self, slot: i16, pages: Vec<String>) {
        let mut editor = megu_ui::gameplay_screens::BookEditorState::new(slot);
        if !pages.is_empty() {
            editor.pages = pages;
        }
        self.book_editor = Some(editor);
        self.clear_gameplay_controls();
        self.set_cursor_grab(false);
    }

    /// Drain server `open_book` instructions decoded by the live session and
    /// route them into the matching book screen. Hand 0 resolves through the
    /// selected hotbar stack and hand 1 through window-0 slot 45 (offhand).
    pub fn sync_open_book_events(&mut self) -> bool {
        let hands = self
            .live
            .as_mut()
            .map(LiveSession::drain_open_book_hands)
            .unwrap_or_default();
        let mut opened = false;
        for hand in hands {
            opened |= self.open_book_for_hand(hand);
        }
        opened
    }

    fn open_book_for_hand(&mut self, hand: u8) -> bool {
        let Some(live) = self.live.as_ref() else {
            return false;
        };
        let slot = match hand {
            0 => 36 + live.hud.selected_slot.min(8) as i32,
            1 => 45,
            _ => return false,
        };
        let Some(stack) = live.player_inventory.get(&slot) else {
            return false;
        };
        let table = protocol_767_table();
        let item_name = table.registry_name("minecraft:item", stack.item_id.max(0) as u32);
        let component = |name: &str| decode_stack_component(stack, name);
        match item_name {
            Some("minecraft:written_book") => {
                let Some(megu_proto::item_components::VerifiedComponent::WrittenBookContent(book)) =
                    component("minecraft:written_book_content")
                else {
                    return false;
                };
                let pages = book
                    .pages
                    .iter()
                    .map(|page| {
                        WireReader::new(&page.text)
                            .read_nbt()
                            .map(|nbt| nbt.extract_text())
                            .unwrap_or_default()
                    })
                    .collect();
                self.open_written_book_viewer(slot as i16, pages, book.title, book.author);
                true
            }
            Some("minecraft:writable_book") => {
                let pages = component("minecraft:writable_book_content")
                    .and_then(|component| match component {
                        megu_proto::item_components::VerifiedComponent::WritableBookContent(
                            pages,
                        ) => Some(pages.into_iter().map(|page| page.text).collect()),
                        _ => None,
                    })
                    .unwrap_or_default();
                self.open_book_editor(slot as i16, pages);
                true
            }
            _ => false,
        }
    }

    /// Open a signed book in the read-only page viewer.
    pub fn open_written_book_viewer(
        &mut self,
        slot: i16,
        pages: Vec<String>,
        title: impl Into<String>,
        author: impl Into<String>,
    ) {
        self.book_editor = Some(megu_ui::gameplay_screens::BookEditorState::new_written(
            slot, pages, title, author,
        ));
        self.clear_gameplay_controls();
        self.set_cursor_grab(false);
    }

    /// Open the local writable-book editor for the selected hotbar stack.
    /// Component decoding is bounded by the protocol's verified component
    /// decoder; no network or disk work occurs on the window thread.
    pub fn open_held_writable_book(&mut self) -> bool {
        let Some(live) = self.live.as_ref() else {
            return false;
        };
        let slot = 36 + live.hud.selected_slot.min(8) as i32;
        let Some(stack) = live.player_inventory.get(&slot) else {
            return false;
        };
        let table = protocol_767_table();
        if table.registry_name("minecraft:item", stack.item_id.max(0) as u32)
            != Some("minecraft:writable_book")
        {
            return false;
        }
        let pages = decode_stack_component(stack, "minecraft:writable_book_content")
            .and_then(|component| match component {
                megu_proto::item_components::VerifiedComponent::WritableBookContent(pages) => {
                    Some(pages.into_iter().map(|page| page.text).collect())
                }
                _ => None,
            })
            .unwrap_or_default();
        self.open_book_editor(slot as i16, pages);
        true
    }
}
