// SPDX-License-Identifier: LGPL-3.0-or-later
//! Exhaustive play-event dispatch and its themed handlers.

use super::*;

impl LiveSession {
    // `ClientPacketListener.handleUpdateRecipes`: settings first, then
    // the `aee.a` state transition against `ClientRecipeBook`.
    pub(in crate::live_session) fn on_play_recipe_book_update(
        &mut self,
        update: Box<WireRecipeBookUpdate>,
    ) {
        self.recipe_book.apply(&update);
    }

    pub(in crate::live_session) fn on_play_open_screen(
        &mut self,
        window_id: i32,
        menu_type: i32,
        title_nbt: Vec<u8>,
    ) {
        let title_text = nbt_text(&title_nbt);
        self.open_screen = Some(LiveOpenScreen {
            window_id,
            menu_type,
            content_slot_count: None,
            title_nbt,
            title_text,
            state_id: 0,
            slots: BTreeMap::new(),
            carried: None,
            // `container_set_data` may arrive before `open_screen`
            // (late opens): the session-level map preserves them
            // and this window picks up whatever was recorded.
            properties: self
                .container_properties
                .iter()
                .filter(|((id, _), _)| *id == window_id)
                .map(|((_, property), value)| (*property, *value))
                .collect(),
        });
    }

    pub(in crate::live_session) fn on_play_horse_screen_open(
        &mut self,
        window_id: u8,
        slots: i32,
        entity_id: i32,
    ) {
        // Mount inventories are not `minecraft:menu` registry ids:
        // `ContainerKind::Horse` maps the wire `slot_count` onto a
        // sentinel `menu_type` (`1000 + chest columns`) that
        // `menu_schema` resolves to vanilla `HorseInventoryMenu`
        // geometry, so `ContainerSetContent`/`ContainerSetSlot`,
        // clicks and `ContainerClose` flow through unchanged.
        let kind = megu_ui::container_screen::ContainerKind::horse(slots, entity_id);
        let window_id = i32::from(window_id);
        let title_text = self.mount_screen_title(entity_id);
        self.open_screen = Some(LiveOpenScreen {
            window_id,
            menu_type: kind.menu_id() as i32,
            content_slot_count: None,
            title_nbt: Vec::new(),
            title_text,
            state_id: 0,
            slots: BTreeMap::new(),
            carried: None,
            properties: self
                .container_properties
                .iter()
                .filter(|((id, _), _)| *id == window_id)
                .map(|((_, property), value)| (*property, *value))
                .collect(),
        });
    }

    pub(in crate::live_session) fn on_play_container_close(&mut self) {
        // Vanilla `ClientPacketListener.handleContainerClose` reads
        // nothing off the packet: it calls
        // `LocalPlayer.clientSideCloseContainer()`, which closes
        // whatever window is open. Matching on the packet's id
        // instead leaves a destroyed/far-away container screen up.
        self.open_screen = None;
        self.ghost_recipe = None;
    }

    pub(in crate::live_session) fn on_play_open_sign_editor(
        &mut self,
        pos: [i32; 3],
        front_side: bool,
    ) {
        self.pending_sign_editor = Some(((pos[0], pos[1], pos[2]), front_side));
    }

    pub(in crate::live_session) fn on_play_open_book(&mut self, hand: u8) {
        const PENDING_OPEN_BOOK_CAP: usize = 4;
        if self.pending_open_book_hands.len() >= PENDING_OPEN_BOOK_CAP {
            self.pending_open_book_hands.pop_front();
        }
        self.pending_open_book_hands.push_back(hand);
    }

    pub(in crate::live_session) fn on_play_container_set_content(
        &mut self,
        window_id: u8,
        state_id: i32,
        slot_count: i32,
        raw_payload: Vec<u8>,
    ) {
        if window_id == 0 {
            // The player's own inventory: servers sync window 0
            // without an `open_screen`, so the `E`-key screen has a
            // live slot source of its own.
            self.player_inventory_state_id = state_id;
            self.bump_hud_revision();
            let carried =
                Self::decode_container_slot_payload(&raw_payload, slot_count, |index, stack| {
                    self.player_inventory.insert(index, stack);
                });
            if let Some(carried) = carried {
                self.player_carried = Some(carried);
            }
            self.sync_hud_inventory();
        } else if let Some(screen) = &mut self.open_screen {
            if screen.window_id == i32::from(window_id) {
                screen.state_id = state_id;
                screen.content_slot_count = Some(slot_count);
                let carried = Self::decode_container_slot_payload(
                    &raw_payload,
                    slot_count,
                    |index, stack| {
                        screen.slots.insert(index, stack);
                    },
                );
                if let Some(carried) = carried {
                    screen.carried = Some(carried);
                }
            }
        };
    }

    pub(in crate::live_session) fn on_play_container_set_slot(
        &mut self,
        window_id: u8,
        state_id: i32,
        slot: i16,
        raw_item: Vec<u8>,
    ) {
        if window_id == 0 {
            self.player_inventory_state_id = state_id;
            self.bump_hud_revision();
            match decode_item_stack_components(&raw_item) {
                Ok((stack, _)) => {
                    if slot < 0 {
                        self.player_carried = Some(stack);
                    } else {
                        self.player_inventory.insert(i32::from(slot), stack);
                    }
                }
                Err(_) => {
                    self.player_inventory.remove(&i32::from(slot));
                }
            }
            self.sync_hud_inventory();
        } else if let Some(screen) = &mut self.open_screen {
            if screen.window_id == i32::from(window_id) {
                screen.state_id = state_id;
                match decode_item_stack_components(&raw_item) {
                    Ok((stack, _)) => {
                        if slot < 0 {
                            screen.carried = Some(stack);
                        } else {
                            screen.slots.insert(i32::from(slot), stack);
                        }
                    }
                    Err(_) => {
                        screen.slots.remove(&i32::from(slot));
                    }
                }
            }
        };
    }

    pub(in crate::live_session) fn on_play_container_set_data(
        &mut self,
        window_id: u8,
        property: i16,
        value: i16,
    ) {
        // Vanilla property indices differ per menu (furnace:
        // 0 burn-left, 1 burn-max, 2 cook progress, 3 cook max;
        // brewing: 0 brew time; enchant: 0-2 level hints, 3 seed).
        // Store the raw pairs — the container UI's schema knows
        // which index maps to which bar.
        self.container_properties
            .insert((i32::from(window_id), property), value);
        if self.container_properties.len() > 256 {
            self.container_properties.clear();
        }
        if let Some(screen) = &mut self.open_screen {
            if screen.window_id == i32::from(window_id) {
                screen.properties.insert(property, value);
            }
        }
        self.bump_hud_revision();
    }

    pub(in crate::live_session) fn on_play_place_ghost_recipe(
        &mut self,
        window_id: u8,
        recipe: String,
    ) {
        // `ClientPacketListener.handlePlaceGhostRecipe` hands the
        // recipe to the open screen's `RecipeBookComponent`; window 0
        // is the player inventory, whose own book owns it. The session
        // keeps the window id so a stale ghost from a closed window can
        // never paint over a newer one.
        self.ghost_recipe = Some((window_id, recipe));
    }

    pub(in crate::live_session) fn on_play_set_carried_item(&mut self, slot: i16) {
        // Server-forced held-item correction (`set_carried_item`
        // S2C) — mirror it into the hotbar highlight.
        let slot = i32::from(slot);
        if (0..9).contains(&slot) {
            self.hud.selected_slot = slot as usize;
            self.sync_hud_map();
            self.bump_hud_revision();
        };
    }

    pub(in crate::live_session) fn on_play_set_entity_motion(
        &mut self,
        eid: i32,
        vx: f64,
        vy: f64,
        vz: f64,
    ) {
        if Some(eid) == self.player_entity_id
            && self.riding_vehicle.is_none()
            && vx.is_finite()
            && vy.is_finite()
            && vz.is_finite()
        {
            // Vanilla `ClientPacketListener.handleSetEntityMotion`:
            // apply server knockback/explosion/wind-charge velocity
            // (already decoded to blocks/tick by `wire_velocity`) to local
            // player prediction when not riding a vehicle.
            self.physics_state.vel = [vx, vy, vz];
            if vy > 0.0 {
                self.physics_state.on_ground = false;
            };
        }
    }

    pub(in crate::live_session) fn on_play_merchant_offers(&mut self, window_id: i32) {
        // Vanilla `ClientPacketListener.handleMerchantOffers`: only refresh when
        // the packet targets the currently open container window.
        if self
            .open_screen
            .as_ref()
            .is_some_and(|screen| screen.window_id == window_id)
        {
            self.bump_hud_revision();
        }
    }
}
