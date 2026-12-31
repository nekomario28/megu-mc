// SPDX-License-Identifier: LGPL-3.0-or-later
//! Input routing: keys, typed characters, and field commits.

use super::input::{nav_button, GamepadButton, TextFieldId, UiAction, UiInputEvent, UiKey};
use super::screens::{
    JigsawField, MultiplayerSubView, StructureBlockAction, SERVER_ADDRESS_FIELD_MAX_LEN,
};
use super::settings_video::{VideoPreset, CUSTOM_FPS_MAX, CUSTOM_FPS_MIN};
use super::tabs::{Screen, SettingsLayoutMode};
use super::ui_state::{UiState, OPT_FIRST_ROW_Y, OPT_FOOTER_H, OPT_ROW_PITCH, OPT_SUB_FIRST_ROW_Y};
use super::widget::{
    WidgetId, FPS_FIELD_MAX_LEN, FRIEND_ID_FIELD_MAX_LEN, FRIEND_NAME_FIELD_MAX_LEN,
    JOIN_FIELD_MAX_LEN, RELAY_FIELD_MAX_LEN, WORLD_NAME_FIELD_MAX_LEN, WORLD_SEARCH_FIELD_MAX_LEN,
    WORLD_SEED_FIELD_MAX_LEN,
};

impl UiState {
    /// Route one input event; returns the actions the app must perform.
    pub fn handle_input(&mut self, ev: UiInputEvent) -> Vec<UiAction> {
        // Input-source tracking runs first so prompt glyphs switch the
        // instant the device family changes (whichever produced the last
        // event wins; small mouse jitter never flips the mode).
        match &ev {
            UiInputEvent::MouseMove { x, y } => {
                let (dx, dy) = self
                    .last_mouse
                    .map_or((0.0, 0.0), |(lx, ly)| ((*x - lx) as f32, (*y - ly) as f32));
                self.last_mouse = Some((*x, *y));
                self.input_mode.on_mouse_motion(dx, dy);
            }
            UiInputEvent::Click { .. } => {
                self.input_mode.on_mouse_button();
            }
            UiInputEvent::KeyPressed(_) | UiInputEvent::CharTyped(_) => {
                self.input_mode.on_keyboard_input();
            }
            UiInputEvent::GamepadPressed(_) => {
                self.input_mode.on_gamepad_input();
            }
        }
        // The claim-map overlay owns all input while open — its actions
        // translate to [`UiAction::Claims`] (or close internally).
        if self.claims_ui.is_some() {
            let actions = self
                .claims_ui
                .as_mut()
                .map(|claims| claims.handle_input(ev, self.render_w, self.render_h))
                .unwrap_or_default();
            return self.apply_claims_actions(actions);
        }
        // Sign-edit owns Escape while open: vanilla's
        // `AbstractSignEditScreen.onClose`/`removed` commits the four
        // edited lines on EVERY exit path — Done, Enter, and Escape
        // alike — via `ServerboundSignUpdatePacket`. So Escape reports
        // the same [`UiAction::CloseSignEditor`] the `[Done]` widget
        // emits rather than navigating Back/Pause underneath the editor.
        if self.sign_editor.is_some()
            && matches!(
                &ev,
                UiInputEvent::KeyPressed(UiKey::Escape)
                    | UiInputEvent::GamepadPressed(GamepadButton::East | GamepadButton::Start)
            )
        {
            return vec![UiAction::CloseSignEditor];
        }
        // Embedded screens own their hit-testing, search focus, and
        // scroll state — while one is up (and no modal blocks it) the
        // raw event is forwarded verbatim and its actions are translated
        // back into [`UiAction`]s.
        if self.modal.is_none() {
            match self.screen {
                Screen::ModManager => return self.forward_to_mod_manager(ev),
                Screen::RecipeBrowser => return self.forward_to_recipe_browser(ev),
                Screen::ResourcePacks => return self.forward_to_resource_packs(ev),
                _ => {}
            }
        }
        match ev {
            UiInputEvent::MouseMove { x, y } => {
                self.hover = self
                    .hit_regions
                    .iter()
                    .find(|r| r.contains(x, y))
                    .map(|r| r.id);
                self.side_effects.cursor_shape = if self.hover.is_some_and(Self::is_widget_text_input) {
                    super::ui_state::UiCursorShape::IBeam
                } else {
                    super::ui_state::UiCursorShape::Default
                };
                // A captured slider or scrollbar keeps the pointer for the whole drag
                // (`Screen.mouseDragged`), even once it leaves the widget's bounds.
                if let Some(id) = self.pointer_capture {
                    return self.drag_pointer(id, x, y);
                }
                Vec::new()
            }
            UiInputEvent::Click { x, y } => self.handle_click(x, y),
            UiInputEvent::KeyPressed(UiKey::Escape)
                if self.capturing_key_binding.take().is_some() =>
            {
                Vec::new()
            }
            // Vanilla's `KeyBindsList` sets the binding to `Not Bound` when
            // Escape lands while a rebind is capturing — it never restores the
            // previous key.
            UiInputEvent::KeyPressed(UiKey::Escape) if self.capturing_keybind_id.is_some() => {
                let Some(id) = self.capturing_keybind_id.take() else {
                    return Vec::new();
                };
                let prior = self.settings.clone();
                self.unbind_key(&id);
                if self.settings == prior {
                    return Vec::new();
                }
                self.push_settings_undo(prior);
                vec![UiAction::SettingsChanged]
            }
            UiInputEvent::KeyPressed(key) => self.handle_key(key),
            UiInputEvent::CharTyped(c) => self.handle_char(c),
            UiInputEvent::GamepadPressed(btn) => match btn {
                GamepadButton::DpadUp => self.handle_key(UiKey::Up),
                GamepadButton::DpadDown => self.handle_key(UiKey::Down),
                GamepadButton::DpadLeft => self.handle_key(UiKey::Left),
                GamepadButton::DpadRight => self.handle_key(UiKey::Right),
                GamepadButton::South => self.handle_key(UiKey::Enter),
                GamepadButton::East | GamepadButton::Start => self.handle_key(UiKey::Escape),
            },
        }
    }

    /// Pointer release — vanilla `Screen.mouseReleased`.
    ///
    /// Ends a slider drag captured by the press (`AbstractSliderButton.
    /// mouseReleased`): the capture is dropped and the value the last drag
    /// step produced stays. It is a separate entry point rather than a
    /// [`UiInputEvent`] variant because a release is state-machine business —
    /// every embedded sub-screen matches that enum exhaustively and none of
    /// them owns a draggable track.
    pub fn pointer_up(&mut self, _x: i32, _y: i32) -> Vec<UiAction> {
        if let Some(captured) = self.pointer_capture.take() {
            // Vanilla `AbstractSliderButton.onRelease`: sliders are silent on press
            // and emit `ui.button.click` (1.0, 0.25) when the drag is released.
            if Self::is_slider_track(captured) {
                self.side_effects.sounds.push(super::ui_state::UiSoundEffect {
                    event: "minecraft:ui.button.click",
                    pitch: 1.0,
                    volume: 0.25,
                });
            }
        }
        Vec::new()
    }

    /// Clear per-step transient side effects (sounds and narration) while preserving
    /// persistent pointer cursor shape and EditBox selection state.
    pub fn clear_step_side_effects(&mut self) {
        self.side_effects.sounds.clear();
        self.side_effects.narration.clear();
    }

    /// `true` when `id` is an editable text input (`EditBox`).
    pub(super) fn is_widget_text_input(id: WidgetId) -> bool {
        id.is_text_field() || id == WidgetId::SingleplayerSearchField
    }

    /// Select all text inside the currently focused `EditBox` (`Ctrl+A`).
    pub fn select_all_focused_text(&mut self) -> bool {
        let has_text = if self.world_search_owns_typing() {
            !self.singleplayer.search_text.is_empty()
        } else {
            self.focused_text_field_text().is_some_and(|t| !t.is_empty())
        };
        self.side_effects.text_selection_all = has_text;
        has_text
    }

    /// Copy selected text from the currently focused `EditBox` (`Ctrl+C`), returning
    /// `Some(UiAction::CopyText(...))` when a selection is active.
    pub fn copy_selected_text(&self) -> Option<UiAction> {
        if !self.side_effects.text_selection_all {
            return None;
        }
        let text = if self.world_search_owns_typing() {
            Some(self.singleplayer.search_text.clone())
        } else {
            self.focused_text_field_text()
        }?;
        if text.is_empty() {
            None
        } else {
            Some(UiAction::CopyText(text))
        }
    }

    /// Canonical Vanilla-style narration token (`<kind>:<label>`) for focus/click events.
    pub(super) fn widget_narration(&self, id: WidgetId) -> Option<String> {
        if Self::is_widget_text_input(id) {
            return Some("edit_box:".to_string());
        }
        let kind = if Self::is_slider_track(id) { "slider" } else { "button" };
        let resolve = |k: &str, fb: &str| -> String {
            self.translations
                .get(k)
                .cloned()
                .unwrap_or_else(|| fb.to_string())
        };
        let label = match id {
            WidgetId::TitleSingleplayer => resolve("menu.singleplayer", "Singleplayer"),
            WidgetId::TitleMultiplayer => resolve("menu.multiplayer", "Multiplayer"),
            WidgetId::TitleSettings | WidgetId::PauseSettings => resolve("menu.options", "Options..."),
            WidgetId::TitleQuit => resolve("menu.quit", "Quit Game"),
            WidgetId::PauseBackToGame => resolve("menu.returnToGame", "Back to Game"),
            WidgetId::PauseAdvancements => resolve("gui.advancements", "Advancements"),
            WidgetId::PauseStatistics => resolve("gui.stats", "Statistics"),
            WidgetId::PauseSaveQuit => resolve("menu.returnToMenu", "Save and Quit to Title"),
            WidgetId::DeathRespawn => resolve("deathScreen.respawn", "Respawn"),
            WidgetId::DeathTitleScreen => resolve("deathScreen.titleScreen", "Title Screen"),
            WidgetId::SettingsDone => resolve("gui.done", "Done"),
            other => format!("{other:?}"),
        };
        Some(format!("{kind}:{label}"))
    }

    /// Bridge from the [`crate::gamepad`] engine: feed one physical
    /// button press edge. The press always flips
    /// [`UiState::input_mode`] to gamepad; buttons with a UI navigation
    /// role ([`nav_button`]) are then routed as
    /// [`UiInputEvent::GamepadPressed`] and produce their usual actions.
    /// `Start` still opens the pause/back path — D-pad hold-repeat stays
    /// with the engine's own `FocusJumped` feed.
    pub fn on_gamepad_button(&mut self, btn: crate::gamepad::GamepadButton) -> Vec<UiAction> {
        self.input_mode.on_gamepad_input();
        nav_button(btn)
            .map(|nav| self.handle_input(UiInputEvent::GamepadPressed(nav)))
            .unwrap_or_default()
    }

    /// Open the claim-map overlay, or re-sync it when it is already up.
    ///
    /// `dimension` and `center` are host facts: the server names the
    /// dimension and the host knows the player's chunk, so `client-ui`
    /// never guesses either. Language and GUI scale come from the local
    /// settings, so the overlay always paints in the language and scale the
    /// rest of the UI is using.
    ///
    /// Opening is not a snapshot reset: cells the host already synced stay,
    /// the map only recenters on the player (a dimension change does drop
    /// the previous dimension's cells — see
    /// [`ClaimsUiState::sync_from_host`](crate::claims_ui::ClaimsUiState::sync_from_host)).
    /// A closed overlay keeps nothing — closing drops its state — so the
    /// first open after a close starts empty and the host's answering
    /// snapshot fills it.
    pub fn open_claims_ui(&mut self, dimension: &str, center: (i32, i32)) {
        let lang = self.lang();
        let ui_scale = self.settings.gui_scale;
        match &mut self.claims_ui {
            Some(claims) => claims.sync_from_host(lang, ui_scale, dimension, center),
            None => {
                let mut claims = crate::claims_ui::ClaimsUiState::new();
                claims.sync_from_host(lang, ui_scale, dimension, center);
                self.claims_ui = Some(claims);
            }
        }
    }

    /// Toggle the claim-map overlay.
    ///
    /// Returns `true` when this call *opened* it — the host releases the
    /// mouse grab and asks the server for a `ClaimsWorld` sync on that
    /// edge — and `false` when it closed an already-open overlay.
    pub fn toggle_claims_ui(&mut self, dimension: &str, center: (i32, i32)) -> bool {
        if self.claims_ui.is_some() {
            self.claims_ui = None;
            return false;
        }
        self.open_claims_ui(dimension, center);
        true
    }

    /// Map the claim-map overlay's actions onto [`UiAction`]s —
    /// `Close` is handled internally, everything else reaches the host.
    pub(super) fn apply_claims_actions(
        &mut self,
        actions: Vec<crate::claims_ui::ClaimsUiAction>,
    ) -> Vec<UiAction> {
        let mut out = Vec::with_capacity(actions.len());
        for action in actions {
            if action == crate::claims_ui::ClaimsUiAction::Close {
                self.claims_ui = None;
            } else {
                out.push(UiAction::Claims(action));
            }
        }
        out
    }

    /// Forward `ev` into [`crate::mod_manager::ModManagerState`] and map its
    /// actions back onto [`UiAction`]. Clicks on native chrome (any
    /// non-`ModManager` region) are routed by [`handle_click`](Self::handle_click)
    /// instead — everything else reaches the sub-screen untouched.
    pub(super) fn forward_to_mod_manager(&mut self, ev: UiInputEvent) -> Vec<UiAction> {
        match ev {
            UiInputEvent::Click { x, y } => {
                if let Some(region) = self.hit_regions.iter().find(|r| r.contains(x, y)).copied() {
                    if !matches!(region.id, WidgetId::ModManager(_)) {
                        return self.handle_click(x, y);
                    }
                    if matches!(
                        region.id,
                        WidgetId::ModManager(
                            crate::mod_manager::ModManagerWidgetId::BuiltinToggle(_)
                        ) | WidgetId::ModManager(
                            crate::mod_manager::ModManagerWidgetId::BuiltinOpenSettings(_)
                        )
                    ) {
                        return self.activate(region.id, x, y, region.rect);
                    }
                }
            }
            UiInputEvent::MouseMove { x, y } => {
                self.hover = self
                    .hit_regions
                    .iter()
                    .find(|r| r.contains(x, y))
                    .map(|r| r.id);
            }
            _ => {}
        }
        let acts = self
            .mod_manager
            .handle_input(ev, self.render_w, self.render_h);
        let mut out = Vec::with_capacity(acts.len());
        for action in acts {
            match action {
                crate::mod_manager::ModManagerAction::Close => {
                    self.back();
                    out.push(UiAction::Back);
                }
                crate::mod_manager::ModManagerAction::OpenUrl(url) => {
                    out.push(UiAction::OpenUrl(url));
                }
                other => out.push(UiAction::ModManager(other)),
            }
        }
        out
    }

    /// Recipe-browser counterpart of [`forward_to_mod_manager`](Self::forward_to_mod_manager).
    pub(super) fn forward_to_recipe_browser(&mut self, ev: UiInputEvent) -> Vec<UiAction> {
        match ev {
            UiInputEvent::Click { x, y } => {
                if let Some(region) = self.hit_regions.iter().find(|r| r.contains(x, y)).copied() {
                    if !matches!(region.id, WidgetId::Recipe(_)) {
                        return self.handle_click(x, y);
                    }
                }
            }
            UiInputEvent::MouseMove { x, y } => {
                self.hover = self
                    .hit_regions
                    .iter()
                    .find(|r| r.contains(x, y))
                    .map(|r| r.id);
            }
            _ => {}
        }
        let acts = self
            .recipe_browser
            .handle_input(ev, self.render_w, self.render_h);
        let mut out = Vec::with_capacity(acts.len());
        for action in acts {
            match action {
                crate::recipe_browser::RecipeBrowserAction::Close => {
                    self.back();
                    out.push(UiAction::Back);
                }
                other => out.push(UiAction::RecipeBrowser(other)),
            }
        }
        out
    }

    /// Resource-packs counterpart of
    /// [`forward_to_recipe_browser`](Self::forward_to_recipe_browser).
    /// `PackSelectionScreen` owns its rows, arrows and the footer pair, so the
    /// raw event goes to the screen and its three host-visible outcomes are
    /// translated here.
    pub(super) fn forward_to_resource_packs(&mut self, ev: UiInputEvent) -> Vec<UiAction> {
        match ev {
            UiInputEvent::Click { x, y } => {
                if let Some(region) = self.hit_regions.iter().find(|r| r.contains(x, y)).copied() {
                    if !matches!(region.id, WidgetId::ResourcePack(_)) {
                        return self.handle_click(x, y);
                    }
                }
            }
            UiInputEvent::MouseMove { x, y } => {
                self.hover = self
                    .hit_regions
                    .iter()
                    .find(|r| r.contains(x, y))
                    .map(|r| r.id);
            }
            _ => {}
        }
        let acts = self
            .resource_packs
            .handle_input(ev, self.render_w, self.render_h);
        let mut out = Vec::with_capacity(acts.len());
        for action in acts {
            out.extend(self.dispatch_resource_packs_action(action));
        }
        out
    }

    /// Translate one `PackSelectionScreen` outcome into the host's
    /// [`UiAction`]s, performing the screen's own Back transition.
    pub(super) fn dispatch_resource_packs_action(
        &mut self,
        action: crate::resource_packs_screen::ResourcePacksAction,
    ) -> Vec<UiAction> {
        match action {
            crate::resource_packs_screen::ResourcePacksAction::ApplyAndClose(selection) => {
                self.resource_packs.mark_clean();
                self.back();
                vec![UiAction::ApplyResourcePacks(selection), UiAction::Back]
            }
            crate::resource_packs_screen::ResourcePacksAction::OpenPackFolder => {
                vec![UiAction::OpenResourcePackFolder]
            }
            crate::resource_packs_screen::ResourcePacksAction::CloseNoChange => {
                self.back();
                vec![UiAction::Back]
            }
        }
    }

    pub(super) fn handle_click(&mut self, x: i32, y: i32) -> Vec<UiAction> {
        let Some(region) = self.hit_regions.iter().find(|r| r.contains(x, y)).copied() else {
            // Click on empty space releases any text field and ends a drag.
            self.pointer_capture = None;
            self.unfocus_fields();
            self.side_effects.text_selection_all = false;
            self.side_effects.cursor_shape = super::ui_state::UiCursorShape::Default;
            return Vec::new();
        };
        self.focus_index = self.hit_regions.iter().position(|r| r.id == region.id);
        let is_text = Self::is_widget_text_input(region.id);
        self.side_effects.cursor_shape = if is_text {
            super::ui_state::UiCursorShape::IBeam
        } else {
            super::ui_state::UiCursorShape::Default
        };
        self.side_effects.text_selection_all = false;
        let is_slider = Self::is_slider_track(region.id);
        let is_scrollbar = region.id == WidgetId::SettingsScrollbar;
        // Vanilla `AbstractWidget.playDownSound`: regular buttons emit `ui.button.click` on press,
        // whereas `EditBox.playDownSound` and `AbstractSliderButton.playDownSound` are no-ops
        // (sliders play `ui.button.click` on `onRelease` instead).
        if !is_text && !is_slider && !is_scrollbar {
            self.side_effects.sounds.push(super::ui_state::UiSoundEffect {
                event: "minecraft:ui.button.click",
                pitch: 1.0,
                volume: 0.25,
            });
        }
        if let Some(narr) = self.widget_narration(region.id) {
            self.side_effects.narration.push(narr);
        }
        if !region.id.is_text_field() {
            self.unfocus_fields();
        }
        // `selectWorld.search` is the one field whose focus lives beside the
        // `TextFieldId` set, so every other click releases it explicitly.
        if region.id != WidgetId::SingleplayerSearchField {
            self.singleplayer.search_focused = false;
        }
        // Vanilla `AbstractSliderButton.onClick` & `AbstractSelectionList.updateScrollingState`
        // capture the pointer so drag steps track continuously even outside the widget bounds.
        self.pointer_capture = (is_slider || is_scrollbar).then_some(region.id);
        self.activate(region.id, x, y, region.rect)
    }

    /// The editable field that owns typing, resolved from the focus flags.
    ///
    /// This is the single owner of "who has the caret": the IME gate, the
    /// gameplay-input swallow and every `Ctrl`/`Cmd` editing chord read it, and
    /// [`any_field_focused`](Self::any_field_focused) is exactly
    /// `focused_text_field().is_some()` — so no second hand-maintained list can
    /// drift away from the fields that actually exist.
    pub fn focused_text_field(&self) -> Option<TextFieldId> {
        use TextFieldId as F;
        if self.fps_field_focused {
            return Some(F::FpsCap);
        }
        if self.join_field_focused {
            return Some(F::JoinCode);
        }
        if self.singleplayer.name_focused {
            return Some(F::WorldName);
        }
        if self.singleplayer.seed_focused {
            return Some(F::WorldSeed);
        }
        if self.singleplayer.edit_name_focused {
            return Some(F::WorldEditName);
        }
        if self.multiplayer.address_focused {
            return Some(F::ServerAddress);
        }
        if self.multiplayer.edit_name_focused {
            return Some(F::ServerEditName);
        }
        if self.multiplayer.edit_address_focused {
            return Some(F::ServerEditAddress);
        }
        if self.friends.name_focused {
            return Some(F::FriendName);
        }
        if self.friends.id_focused {
            return Some(F::FriendId);
        }
        if self.friends.relay_focused {
            return Some(F::RelayAddress);
        }
        if self.screen == Screen::CommandBlock && self.command_block.command_focused {
            return Some(F::CommandBlockCommand);
        }
        if self.screen == Screen::StructureBlock {
            if self.structure_block.name_focused {
                return Some(F::StructureBlockName);
            }
            if self.structure_block.seed_focused {
                return Some(F::StructureBlockSeed);
            }
        }
        if self.screen == Screen::JigsawBlock {
            if let Some(field) = self.jigsaw_block.focused_field() {
                return Some(F::Jigsaw(field));
            }
        }
        None
    }

    /// `true` while any editable text field owns typing.
    pub(super) fn any_field_focused(&self) -> bool {
        self.focused_text_field().is_some()
    }

    /// `true` while `SelectWorldScreen`'s `selectWorld.search` box owns typing.
    ///
    /// It is deliberately outside [`TextFieldId`]: that set is the host's IME
    /// surface list for fields whose text is committed, while the search box
    /// only narrows the visible world rows — so its caret is owned here and
    /// [`Self::any_field_focused`] stays exactly `focused_text_field()`.
    pub(super) fn world_search_owns_typing(&self) -> bool {
        self.screen == Screen::Singleplayer && self.singleplayer.search_focused
    }

    /// The focused field's text — a caret-less `EditBox`'s whole-box selection,
    /// which is what vanilla `Ctrl+C`/`Ctrl+X` copy. `None` when no field owns
    /// typing or the field is empty (a chord never overwrites the clipboard
    /// with nothing).
    pub fn focused_text_field_text(&self) -> Option<String> {
        self.focused_text_field()
            .and_then(|field| self.text_field_text(field))
    }

    /// The text `field` holds. `None` while the field is empty, so a chord never
    /// overwrites the clipboard with nothing.
    pub fn text_field_text(&self, field: TextFieldId) -> Option<String> {
        let text = match field {
            TextFieldId::FpsCap => self.fps_field_text.clone(),
            TextFieldId::JoinCode => self.join_code_text.clone(),
            TextFieldId::WorldName => self.singleplayer.new_name.clone(),
            TextFieldId::WorldSeed => self.singleplayer.seed_text.clone(),
            TextFieldId::WorldEditName => self.singleplayer.edit_name_text.clone(),
            TextFieldId::ServerAddress => self.multiplayer.address_text.clone(),
            TextFieldId::ServerEditName => self.multiplayer.edit_name_text.clone(),
            TextFieldId::ServerEditAddress => self.multiplayer.edit_address_text.clone(),
            TextFieldId::FriendName => self.friends.add_name_text.clone(),
            TextFieldId::FriendId => self.friends.add_id_text.clone(),
            TextFieldId::RelayAddress => self.friends.relay_addr_text.clone(),
            TextFieldId::CommandBlockCommand => self.command_block.command.clone(),
            TextFieldId::StructureBlockName => self.structure_block.name.clone(),
            TextFieldId::StructureBlockSeed => self.structure_block.seed.clone(),
            TextFieldId::Jigsaw(field) => match field {
                JigsawField::TargetPool => self.jigsaw_block.target_pool.clone(),
                JigsawField::Name => self.jigsaw_block.name.clone(),
                JigsawField::Target => self.jigsaw_block.target.clone(),
                JigsawField::FinalState => self.jigsaw_block.final_state.clone(),
            },
        };
        (!text.is_empty()).then_some(text)
    }

    /// Delete the focused field's whole content through the same `Backspace`
    /// route its own key takes, so every field keeps its cap, its character
    /// filter and its side effects (`add_error` clearing, status resets).
    pub fn clear_focused_text_field(&mut self) {
        let Some(len) = self
            .focused_text_field_text()
            .map(|text| text.chars().count())
        else {
            return;
        };
        for _ in 0..len {
            self.handle_key_in_field(UiKey::Backspace);
        }
    }

    /// Scroll a menu when keyboard focus reaches the edge of the visible
    /// content viewport. Returns `true` when the key was consumed purely
    /// as a scroll step; after the next render the newly revealed control
    /// is focusable, which gives vanilla-style focus-scroll-into-view.
    pub(super) fn keyboard_edge_scroll(&mut self, dir: i32) -> bool {
        let scale_u = self.effective_scale(self.render_h.max(1));
        let scale = scale_u as i32;
        let logical_h = if self.render_h == 0 {
            240
        } else {
            (self.render_h / scale_u) as i32
        };
        let logical_w = if self.render_w == 0 {
            320
        } else {
            (self.render_w / scale_u) as i32
        };
        let limit = self.active_menu_scroll_limit(logical_w, logical_h) as i32;
        // Settings scroll one vanilla `OptionsList` row per step inside the
        // 33px footer band (`OPT_FIRST_ROW_Y` is the unscrolled first-row
        // top); the other scrollable menus keep the approximations their own
        // layouts still use. Resolved before the scroll slot is borrowed
        // mutably, since both read `self`.
        let (content_top, content_bottom, step) = match self.screen {
            // Megu's tabbed screen starts below its tab strip; a vanilla
            // sub-screen starts one button row higher.
            Screen::Settings(tab)
                if self.settings_layout == SettingsLayoutMode::VanillaSubScreen
                    && self.has_vanilla_sub_screen(tab) =>
            {
                (OPT_SUB_FIRST_ROW_Y, logical_h - OPT_FOOTER_H, OPT_ROW_PITCH)
            }
            Screen::Settings(_) => (OPT_FIRST_ROW_Y, logical_h - OPT_FOOTER_H, OPT_ROW_PITCH),
            _ => (66, logical_h - 42, 24),
        };
        let Some(focus) = self
            .focus_index
            .and_then(|i| self.hit_regions.get(i).copied())
        else {
            return false;
        };
        let Some(slot) = self.active_menu_scroll_mut() else {
            return false;
        };
        let y = focus.rect.y / scale;
        let bottom = focus.rect.bottom() / scale;
        if dir > 0 && *slot < limit as usize && bottom >= content_bottom {
            *slot = (*slot as i32 + step).min(limit) as usize;
            return true;
        }
        if dir < 0 && *slot > 0 && y <= content_top {
            *slot = slot.saturating_sub(step as usize);
            return true;
        }
        false
    }

    pub(super) fn handle_key(&mut self, key: UiKey) -> Vec<UiAction> {
        // `selectWorld.search` is the `SelectWorldScreen` list's `EditBox`; it
        // owns typing (Escape releases it) until another field takes focus.
        if self.world_search_owns_typing() {
            return match key {
                UiKey::Backspace => {
                    self.singleplayer.search_text.pop();
                    self.singleplayer.scroll = 0;
                    Vec::new()
                }
                UiKey::Enter => {
                    self.singleplayer.search_focused = false;
                    Vec::new()
                }
                UiKey::Escape => {
                    self.singleplayer.search_focused = false;
                    Vec::new()
                }
                UiKey::Tab => {
                    self.singleplayer.search_focused = false;
                    self.focus_step(1);
                    Vec::new()
                }
                _ => Vec::new(),
            };
        }
        // While a text field owns typing, most keys feed the field.
        if self.any_field_focused() {
            return self.handle_key_in_field(key);
        }
        match key {
            UiKey::Escape => self.escape(),
            UiKey::Tab => {
                if self.screen == Screen::InGameHud {
                    self.hud.show_player_list = !self.hud.show_player_list;
                    Vec::new()
                } else {
                    self.focus_step(1);
                    Vec::new()
                }
            }
            UiKey::Up => {
                if !self.keyboard_edge_scroll(-1) {
                    self.focus_step(-1);
                }
                Vec::new()
            }
            UiKey::Down => {
                if !self.keyboard_edge_scroll(1) {
                    self.focus_step(1);
                }
                Vec::new()
            }
            UiKey::Left => self.arrow_adjust(-1),
            UiKey::Right => self.arrow_adjust(1),
            UiKey::Enter | UiKey::Space => self.activate_focused(),
            UiKey::Backspace => Vec::new(),
        }
    }

    pub(super) fn handle_key_in_field(&mut self, key: UiKey) -> Vec<UiAction> {
        match key {
            UiKey::Enter => self.commit_fields(),
            UiKey::Escape => {
                self.unfocus_fields();
                Vec::new()
            }
            UiKey::Backspace => {
                if self.fps_field_focused {
                    self.fps_field_text.pop();
                } else if self.join_field_focused {
                    self.join_code_text.pop();
                    self.join_error = false;
                } else if self.singleplayer.name_focused {
                    self.singleplayer.new_name.pop();
                } else if self.singleplayer.seed_focused {
                    self.singleplayer.seed_text.pop();
                } else if self.singleplayer.edit_name_focused {
                    self.singleplayer.edit_name_text.pop();
                } else if self.multiplayer.address_focused {
                    self.multiplayer.address_text.pop();
                    self.multiplayer.status = None;
                } else if self.multiplayer.edit_name_focused {
                    self.multiplayer.edit_name_text.pop();
                    self.multiplayer.status = None;
                } else if self.multiplayer.edit_address_focused {
                    self.multiplayer.edit_address_text.pop();
                    self.multiplayer.status = None;
                } else if self.screen == Screen::CommandBlock && self.command_block.command_focused
                {
                    self.command_block.command.pop();
                } else if self.screen == Screen::StructureBlock && self.structure_block.name_focused
                {
                    self.structure_block.name.pop();
                } else if self.screen == Screen::StructureBlock && self.structure_block.seed_focused
                {
                    self.structure_block.seed.pop();
                } else if self.screen == Screen::JigsawBlock {
                    match self.jigsaw_block.focused_field {
                        Some(JigsawField::TargetPool) => {
                            self.jigsaw_block.target_pool.pop();
                        }
                        Some(JigsawField::Name) => {
                            self.jigsaw_block.name.pop();
                        }
                        Some(JigsawField::Target) => {
                            self.jigsaw_block.target.pop();
                        }
                        Some(JigsawField::FinalState) => {
                            self.jigsaw_block.final_state.pop();
                        }
                        None => {}
                    }
                } else if self.friends.name_focused {
                    self.friends.add_name_text.pop();
                    self.friends.add_error = None;
                } else if self.friends.id_focused {
                    self.friends.add_id_text.pop();
                    self.friends.add_error = None;
                } else if self.friends.relay_focused {
                    self.friends.relay_addr_text.pop();
                }
                Vec::new()
            }
            UiKey::Tab => {
                self.unfocus_fields();
                self.focus_step(1);
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    pub(super) fn handle_char(&mut self, c: char) -> Vec<UiAction> {
        // Ctrl+Z / Ctrl+Y arrive as control characters when no text
        // field owns typing: session undo/redo on the settings screen.
        if self.modal.is_none()
            && !self.any_field_focused()
            && matches!(self.screen, Screen::Settings(_))
        {
            match c {
                '\u{1a}' => return self.undo_settings(),
                '\u{19}' => return self.redo_settings(),
                _ => {}
            }
        }
        if self.world_search_owns_typing() {
            if !c.is_control() {
                if self.side_effects.text_selection_all {
                    self.singleplayer.search_text.clear();
                    self.side_effects.text_selection_all = false;
                }
                if self.singleplayer.search_text.chars().count() < WORLD_SEARCH_FIELD_MAX_LEN {
                    self.singleplayer.search_text.push(c);
                    // A narrowed list can leave the old offset past the end.
                    self.singleplayer.scroll = 0;
                }
            }
            return Vec::new();
        }
        if self.fps_field_focused {
            if c.is_ascii_digit() && self.fps_field_text.len() < FPS_FIELD_MAX_LEN {
                self.fps_field_text.push(c);
                self.fps_field_error = false;
            }
        } else if self.join_field_focused {
            if (c.is_ascii_alphanumeric() || c == '-' || c == ':')
                && self.join_code_text.len() < JOIN_FIELD_MAX_LEN
            {
                // Verbatim: the field takes either a `MEGU-XXXX-XXXX` invite
                // code (the parser folds case itself) or a pasted
                // `megu-friend:` guest link, whose lowercase scheme the host
                // matches exactly — upper-casing here broke every pasted link.
                self.join_code_text.push(c);
                self.join_error = false;
            }
        } else if self.friends.name_focused {
            if !c.is_control()
                && self.friends.add_name_text.chars().count() < FRIEND_NAME_FIELD_MAX_LEN
            {
                self.friends.add_name_text.push(c);
                self.friends.add_error = None;
            }
        } else if self.friends.id_focused {
            if (c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | ' '))
                && self.friends.add_id_text.len() < FRIEND_ID_FIELD_MAX_LEN
            {
                // Verbatim, never upper-cased: the protocol prefix is the
                // lowercase `megu-id:` (`Frl3Identity::friend_id`), so
                // folding the case here corrupted every pasted id and every
                // `Ctrl+V` into this field. The host re-validates fail-closed.
                self.friends.add_id_text.push(c);
                self.friends.add_error = None;
            }
        } else if self.friends.relay_focused {
            if (c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']'))
                && self.friends.relay_addr_text.chars().count() < RELAY_FIELD_MAX_LEN
            {
                self.friends.relay_addr_text.push(c);
            }
        } else if self.singleplayer.name_focused {
            if !c.is_control()
                && self.singleplayer.new_name.chars().count() < WORLD_NAME_FIELD_MAX_LEN
            {
                self.singleplayer.new_name.push(c);
            }
        } else if self.singleplayer.seed_focused
            && !c.is_control()
            && self.singleplayer.seed_text.chars().count() < WORLD_SEED_FIELD_MAX_LEN
        {
            self.singleplayer.seed_text.push(c);
        } else if self.singleplayer.edit_name_focused {
            if !c.is_control()
                && self.singleplayer.edit_name_text.chars().count() < WORLD_NAME_FIELD_MAX_LEN
            {
                self.singleplayer.edit_name_text.push(c);
            }
        } else if self.multiplayer.address_focused
            && (c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']'))
            && self.multiplayer.address_text.chars().count() < SERVER_ADDRESS_FIELD_MAX_LEN
        {
            self.multiplayer.address_text.push(c);
            self.multiplayer.status = None;
        } else if self.multiplayer.edit_name_focused {
            if !c.is_control()
                && self.multiplayer.edit_name_text.chars().count() < WORLD_NAME_FIELD_MAX_LEN
            {
                self.multiplayer.edit_name_text.push(c);
                self.multiplayer.status = None;
            }
        } else if self.multiplayer.edit_address_focused
            && (c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '[' | ']'))
            && self.multiplayer.edit_address_text.chars().count() < SERVER_ADDRESS_FIELD_MAX_LEN
        {
            self.multiplayer.edit_address_text.push(c);
            self.multiplayer.status = None;
        } else if self.screen == Screen::CommandBlock && self.command_block.command_focused {
            if !c.is_control() && self.command_block.command.chars().count() < 32_500 {
                self.command_block.command.push(c);
            }
        } else if self.screen == Screen::StructureBlock && self.structure_block.name_focused {
            if !c.is_control() && self.structure_block.name.chars().count() < 128 {
                self.structure_block.name.push(c);
            }
        } else if self.screen == Screen::StructureBlock && self.structure_block.seed_focused {
            if !c.is_control()
                && self.structure_block.seed.chars().count() < WORLD_SEED_FIELD_MAX_LEN
            {
                self.structure_block.seed.push(c);
            }
        } else if self.screen == Screen::JigsawBlock && !c.is_control() {
            match self.jigsaw_block.focused_field {
                Some(JigsawField::TargetPool)
                    if self.jigsaw_block.target_pool.chars().count() < 128 =>
                {
                    self.jigsaw_block.target_pool.push(c);
                }
                Some(JigsawField::Name) if self.jigsaw_block.name.chars().count() < 128 => {
                    self.jigsaw_block.name.push(c);
                }
                Some(JigsawField::Target) if self.jigsaw_block.target.chars().count() < 128 => {
                    self.jigsaw_block.target.push(c);
                }
                Some(JigsawField::FinalState)
                    if self.jigsaw_block.final_state.chars().count() < 128 =>
                {
                    self.jigsaw_block.final_state.push(c);
                }
                _ => {}
            }
        }
        Vec::new()
    }

    /// Commit whichever text field is focused; FPS validates `0` or
    /// `10..=2000`, join validates the `MEGU-XXXX-XXXX` shape.
    pub(super) fn commit_fields(&mut self) -> Vec<UiAction> {
        if self.fps_field_focused {
            match self.fps_field_text.parse::<u32>() {
                Ok(v) if v == 0 || (CUSTOM_FPS_MIN..=CUSTOM_FPS_MAX).contains(&v) => {
                    let prior = self.settings.clone();
                    self.settings.video.fps_cap = v;
                    self.settings.video.preset = VideoPreset::Custom;
                    self.push_settings_undo(prior);
                    self.unfocus_fields();
                    vec![UiAction::SettingsChanged]
                }
                _ => {
                    self.fps_field_error = true;
                    Vec::new()
                }
            }
        } else if self.join_field_focused {
            self.unfocus_fields();
            self.try_join()
        } else if self.singleplayer.name_focused {
            // Form flow: Enter in the name field steps down to the seed
            // field instead of launching half-typed input.
            self.singleplayer.name_focused = false;
            self.singleplayer.seed_focused = true;
            Vec::new()
        } else if self.singleplayer.seed_focused {
            self.unfocus_fields();
            self.try_create_world()
        } else if self.singleplayer.edit_name_focused {
            self.unfocus_fields();
            self.try_save_edit_world()
        } else if self.multiplayer.address_focused {
            self.unfocus_fields();
            if self.multiplayer.sub_view == MultiplayerSubView::DirectConnect {
                self.try_direct_connect_server()
            } else {
                self.try_join_server()
            }
        } else if self.multiplayer.edit_name_focused {
            self.multiplayer.edit_name_focused = false;
            self.multiplayer.edit_address_focused = true;
            Vec::new()
        } else if self.multiplayer.edit_address_focused {
            self.unfocus_fields();
            self.try_save_edit_server()
        } else if self.screen == Screen::CommandBlock && self.command_block.command_focused {
            self.unfocus_fields();
            self.commit_command_block()
        } else if self.screen == Screen::StructureBlock
            && (self.structure_block.name_focused || self.structure_block.seed_focused)
        {
            self.unfocus_fields();
            self.commit_structure_block(StructureBlockAction::Update)
        } else if self.screen == Screen::JigsawBlock && self.jigsaw_block.focused_field.is_some() {
            self.unfocus_fields();
            self.commit_jigsaw_block()
        } else if self.friends.name_focused {
            // Form flow: Enter in the name field steps down to the
            // `megu-id:` field instead of adding half-typed input.
            self.friends.name_focused = false;
            self.friends.id_focused = true;
            Vec::new()
        } else if self.friends.id_focused {
            self.unfocus_fields();
            self.try_add_friend()
        } else if self.friends.relay_focused {
            self.unfocus_fields();
            vec![UiAction::SaveRelayAddr {
                addr: self.friends.relay_addr_text.trim().to_string(),
            }]
        } else {
            Vec::new()
        }
    }
}
