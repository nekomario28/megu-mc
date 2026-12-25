// SPDX-License-Identifier: LGPL-3.0-or-later
//! Text surfaces: chat bar, IME anchoring, clipboard chords and the sign editor.

use super::*;

/// Whether closing the sign editor ships `sign_update`.
///
/// Vanilla 1.21.1 `AbstractSignEditScreen.removed()` sends
/// `ServerboundSignUpdatePacket` whenever the screen goes away — Done,
/// Enter on the last line and Escape alike — so every exit path saves and
/// there is no discard path. `done` is kept because the call sites carry
/// the user's intent, not a gate.
pub fn should_send_sign_update(_done: bool) -> bool {
    true
}

/// Vanilla's chat length cap — paste and IME feeds into the chat bar
/// stop at this many characters.
pub(in crate::window) const CHAT_FIELD_MAX_CHARS: usize = 256;

/// Upper bound on `Backspace` replays when a delegated search field is cleared.
/// Every search field is capped well below this by its own model, so the bound
/// only guards against a pathological loop.
pub(in crate::window) const SEARCH_CLEAR_MAX_STEPS: usize = 512;

/// Which text-editing surface owns typing, and therefore the
/// `Ctrl`/`Cmd` editing chords (`A` select-all, `C` copy, `X` cut,
/// `V` paste).
///
/// Vanilla has one `EditBox` implementation behind every field, so all four
/// chords work everywhere. Megu's surfaces are separate models with separate
/// key routers, and before this enum two hand-maintained lists disagreed:
/// `clipboard_chord` matched only `V`/`C` while `clipboard_copy`'s fallback
/// knew only five of the fields `text_input_active` accepted, which left
/// `Ctrl+C` dead in the sign editor, the anvil rename, the book editor, the
/// creative search and both search browsers. One enum now names every surface
/// once, and [`GpuApp::text_surface_selection`] / [`GpuApp::text_surface_clear`]
/// give each of them the selection semantics the chords need.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::window) enum TextSurface {
    /// `ChatScreen` input — the only surface with a real caret + selection.
    ChatBar,
    /// Sign editor overlay (four lines, caret per line).
    SignEditor,
    /// Writable-book editor (page text or the signing title).
    BookEditor,
    /// Anvil rename field on the open container screen.
    ContainerRename,
    /// Recipe-book search field on the open container screen.
    RecipeBookSearch,
    /// Creative inventory search tab.
    CreativeSearch,
    /// Recipe-overlay search inside an open container.
    RecipeOverlaySearch,
    /// Recipe browser screen search.
    RecipeSearch,
    /// Mod manager screen search.
    ModSearch,
    /// Video screen custom-FPS field.
    FpsField,
    /// Friends "join code" field.
    JoinField,
    /// Singleplayer world-name field.
    WorldNameField,
    /// Singleplayer seed field.
    WorldSeedField,
    /// Multiplayer direct-connect field.
    ServerAddressField,
    /// Command block editor command input field.
    CommandBlockField,
    /// Structure block editor name or seed field.
    StructureBlockField,
    /// Jigsaw block editor active text field.
    JigsawBlockField,
}

pub fn sign_face_lines(nbt: &NbtValue, is_front: bool) -> Option<[String; 4]> {
    fn flatten(value: &megu_core::json::JsonValue, out: &mut String) {
        use megu_core::json::JsonValue;
        match value {
            JsonValue::String(text) => out.push_str(text),
            JsonValue::Array(values) => {
                for value in values {
                    flatten(value, out);
                }
            }
            JsonValue::Object(fields) => {
                if let Some((_, JsonValue::String(text))) =
                    fields.iter().find(|(key, _)| key == "text")
                {
                    out.push_str(text);
                }
                if let Some((_, extra)) = fields.iter().find(|(key, _)| key == "extra") {
                    flatten(extra, out);
                }
            }
            _ => {}
        }
    }
    let NbtValue::Compound(root) = nbt else {
        return None;
    };
    let face_name = if is_front { "front_text" } else { "back_text" };
    let NbtValue::Compound(face) = root.get(face_name)? else {
        return None;
    };
    let NbtValue::List(messages) = face.get("messages")? else {
        return None;
    };
    let mut lines = [String::new(), String::new(), String::new(), String::new()];
    for (line, message) in lines.iter_mut().zip(messages.iter()) {
        let NbtValue::String(json) = message else {
            continue;
        };
        if let Ok(value) = megu_core::json::parse_json(json) {
            flatten(&value, line);
        } else {
            *line = json.clone();
        }
    }
    Some(lines)
}

/// Which text surface owns the caret, resolved into the geometry source the
/// IME candidate anchor needs. Kept as a value so [`ime_anchor_device_rect`]
/// is pure and testable without a real window.
#[derive(Clone, Copy, Debug)]
pub(in crate::window) enum ImeAnchorSource {
    /// The open chat/command input strip.
    ChatInput,
    /// The sign editor's centre band.
    SignEditor,
    /// A focused widget's hit region — already in device pixels.
    Widget(UiRect),
    /// Bottom-left strip so the popup never lands on the crosshair.
    Fallback,
}

/// GUI-unit rect of the open chat/command input strip.
///
/// The owner of this box is `layout::hud_chat_input` (`x = 2`, `h - 13`, three
/// fifths of the viewport clamped into `80..=w-8`, height `11`). Its numbers are
/// mirrored here because the painter's helper is private to `client-ui`; if the
/// box moves, both move together — the IME anchor is the only consumer outside
/// that module.
pub(in crate::window) fn chat_input_logical_rect(w: i32, h: i32) -> UiRect {
    let max_w = (w - 8).max(16);
    let min_w = 80.min(max_w);
    let box_w = ((w * 3) / 5).clamp(min_w, max_w);
    UiRect::new(2, h - 13, box_w.max(1) as u32, 11)
}

/// The GUI grid the anchored surface is actually painted on.
///
/// `layout::layout_scale` clamps vanilla's scale by the hotbar width
/// (`width / HotbarLayout::TOTAL_WIDTH`) while the in-game HUD is up, so the
/// chat strip can sit one scale step below `effective_scale` on a narrow
/// window. The anchor has to use that same grid or it points at the wrong row.
pub(in crate::window) fn ime_gui_scale(w: i32, effective: u32, in_game_hud: bool) -> u32 {
    let effective = effective.max(1);
    if !in_game_hud {
        return effective;
    }
    let width_limit = (w.max(1) as u32 / megu_ui::layout::HotbarLayout::TOTAL_WIDTH as u32).max(1);
    effective.min(width_limit)
}

/// Device-pixel IME candidate anchor for one text surface.
///
/// `w`/`h` are the framebuffer extent and `gui_scale` the frame's integer GUI
/// scale; every GUI-unit box is scaled once here, because
/// `Window::set_ime_cursor_area` reads physical pixels. `None` for a
/// degenerate viewport — the caller then keeps the popup off-screen rather
/// than inventing a coordinate space.
pub(in crate::window) fn ime_anchor_device_rect(
    source: ImeAnchorSource,
    w: i32,
    h: i32,
    gui_scale: u32,
) -> Option<(i32, i32, u32, u32)> {
    if let ImeAnchorSource::Widget(rect) = source {
        // Hit regions come from `Ctx::region`, which already scaled them to
        // device pixels — scaling again would double the offset.
        return Some((rect.x, rect.y, rect.w.max(1), rect.h.max(8)));
    }
    let space = GuiSpace::from_physical(w as f32, h as f32, gui_scale)?;
    let (logical_w, logical_h) = space.logical_size();
    let (logical_w, logical_h) = (logical_w as i32, logical_h as i32);
    let rect = if let ImeAnchorSource::ChatInput = source {
        chat_input_logical_rect(logical_w, logical_h)
    } else if let ImeAnchorSource::SignEditor = source {
        UiRect::new(
            logical_w / 4,
            logical_h / 2,
            (logical_w / 2).max(1) as u32,
            12,
        )
    } else {
        UiRect::new(
            2,
            (logical_h - 40).max(0),
            280.min(logical_w).max(1) as u32,
            12,
        )
    };
    let device = space.to_device_rect(rect);
    Some((
        device.x.max(0),
        device.y.max(0),
        device.w.max(1),
        device.h.max(1),
    ))
}

/// Mirror the open `ZshCommandBar` into `hud.chat_input` — the HUD
/// draws the vanilla-style input strip + suggestion popup from that
/// mirror each frame (`sync_hud_to` clones `live.hud` over `ui.hud`,
/// so callers run this after the clone in `render_frame` and on every
/// key the bar consumes).
pub(in crate::window) fn sync_chat_input_hud(
    input: &mut megu_ui::hud_widgets::ChatInputOverlay,
    bar: Option<&ZshCommandBar>,
    show_suggestions: bool,
) {
    match bar {
        Some(bar) => {
            input.open = true;
            if input.text != bar.text() {
                input.text.clear();
                input.text.push_str(bar.text());
            }
            input.cursor = bar.text()[..bar.cursor()].chars().count();
            if !show_suggestions {
                input.completions.clear();
                input.completion_index = megu_ui::hud_widgets::NO_COMPLETION;
            } else if let Some((list, selected)) = bar.completion_menu_list() {
                input.completions = list;
                input.completion_index = selected;
            } else {
                input.completions.clear();
                input.completions.extend(
                    bar.completions()
                        .into_iter()
                        .map(|candidate| candidate.text),
                );
                input.completion_index = megu_ui::hud_widgets::NO_COMPLETION;
            }
        }
        None => {
            input.open = false;
            input.text.clear();
            input.completions.clear();
            input.completion_index = megu_ui::hud_widgets::NO_COMPLETION;
        }
    }
}

impl GpuApp {
    /// The text surface that owns typing this frame, in
    /// [`Self::committed_text_actions`] priority order.
    ///
    /// This is the single owner of "who has the caret": the input swallower,
    /// the IME gate and every `Ctrl`/`Cmd` editing chord read it, so a surface
    /// can never accept `Ctrl+V` while being invisible to `Ctrl+C` (the
    /// two-list drift the client audit found). `None` means no surface owns
    /// typing and gameplay input flows normally.
    fn text_surface(&self) -> Option<TextSurface> {
        use TextSurface as S;
        if self.ui.sign_editor.is_some() {
            return Some(S::SignEditor);
        }
        if self.chat_bar.is_some() {
            return Some(S::ChatBar);
        }
        if self.book_editor.is_some() {
            return Some(S::BookEditor);
        }
        if self
            .container_screen
            .as_ref()
            .is_some_and(|s| s.rename_focused)
        {
            return Some(S::ContainerRename);
        }
        if self
            .container_screen
            .as_ref()
            .is_some_and(|s| s.recipe_book_search_focused())
        {
            return Some(S::RecipeBookSearch);
        }
        if self
            .creative_inventory
            .as_ref()
            .is_some_and(|state| state.tab == megu_ui::creative_screen::CreativeTab::Search)
        {
            return Some(S::CreativeSearch);
        }
        if self.ui.settings.qol.recipe_overlay_enabled
            && self.container_screen.is_some()
            && self.ui.recipe_browser.search_focused()
        {
            return Some(S::RecipeOverlaySearch);
        }
        if self.ui.fps_field_active() {
            return Some(S::FpsField);
        }
        if self.ui.join_field_active() {
            return Some(S::JoinField);
        }
        if self.ui.world_name_field_active() {
            return Some(S::WorldNameField);
        }
        if self.ui.world_seed_field_active() {
            return Some(S::WorldSeedField);
        }
        if self.ui.server_address_field_active() {
            return Some(S::ServerAddressField);
        }
        if self.ui.screen == Screen::RecipeBrowser && self.ui.recipe_browser.search_focused() {
            return Some(S::RecipeSearch);
        }
        if self.ui.screen == Screen::ModManager && self.ui.mod_manager.search_focused() {
            return Some(S::ModSearch);
        }
        if self.ui.screen == Screen::CommandBlock && self.ui.command_block.command_field_active() {
            return Some(S::CommandBlockField);
        }
        if self.ui.screen == Screen::StructureBlock
            && (self.ui.structure_block.name_field_active()
                || self.ui.structure_block.seed_field_active())
        {
            return Some(S::StructureBlockField);
        }
        if self.ui.screen == Screen::JigsawBlock && self.ui.jigsaw_block.focused_field().is_some() {
            return Some(S::JigsawBlockField);
        }
        None
    }

    /// `true` while an editable text surface owns typing: the in-game chat
    /// bar, the server-driven sign editor, any focused UI text field, or a
    /// delegated sub-screen's search field. IME enablement, the gameplay-input
    /// swallow and the clipboard chords all key off this — during raw WASD
    /// gameplay it is `false`.
    pub(in crate::window) fn text_input_active(&self) -> bool {
        self.text_surface().is_some()
    }

    /// `Ctrl` (every platform) or `Cmd` (macOS) currently held — the
    /// copy/paste chord modifier.
    pub(in crate::window) fn clipboard_modifier_held(&self) -> bool {
        self.modifiers.control_key() || (cfg!(target_os = "macos") && self.modifiers.super_key())
    }

    /// `true` when an `A`/`C`/`X`/`V` press is an editing chord
    /// (`Ctrl`/`Cmd`+key) with a live text surface to feed.
    ///
    /// All four vanilla `EditBox` chords share this one gate — `Ctrl+A`
    /// select-all, `Ctrl+C` copy, `Ctrl+X` cut, `Ctrl+V` paste — so a surface
    /// can never accept one and drop another.
    pub(in crate::window) fn clipboard_chord(&self, code: KeyCode, state: ElementState) -> bool {
        state == ElementState::Pressed
            && self.clipboard_modifier_held()
            && self.text_input_active()
            && matches!(
                code,
                KeyCode::KeyA | KeyCode::KeyC | KeyCode::KeyX | KeyCode::KeyV
            )
    }

    /// Run one [`Self::clipboard_chord`] press against the active text
    /// surface. Every key router (global `handle_key`, `chat_bar_key`,
    /// `sign_editor_key`) funnels here, so the four chords behave identically
    /// on every surface.
    pub(in crate::window) fn handle_clipboard_chord(&mut self, code: KeyCode, event_loop: &ActiveEventLoop) {
        match code {
            KeyCode::KeyV => {
                for action in self.clipboard_paste_actions() {
                    self.apply_ui_action(&action, event_loop);
                }
            }
            KeyCode::KeyC => self.clipboard_copy(),
            KeyCode::KeyX => self.clipboard_cut(),
            KeyCode::KeyA => self.clipboard_select_all(),
            _ => {}
        }
    }

    /// Push the current text-input state to the OS's IME: allowed while
    /// a text surface owns typing (chat bar, focused UI field, delegated
    /// search), forbidden during raw 3D gameplay so the compositor can
    /// never hijack WASD movement keys. Only transitions reach
    /// `set_ime_allowed`; while typing is live the candidate-window
    /// anchor (`set_ime_cursor_area`) tracks whichever surface owns the
    /// caret so Fcitx5/IBus popups land beside the input, not the
    /// crosshair. Losing the text surface clears the tracked
    /// composition state so a stale preedit can't corrupt the next
    /// commit.
    pub(in crate::window) fn update_ime(&mut self) {
        let allowed = self.text_input_active();
        if allowed {
            let area = self.ime_cursor_area();
            if area != self.ime_state.ime_cursor_area {
                self.ime_state.set_ime_cursor_area(area);
                if let Some(active) = &self.active {
                    let (x, y, w, h) = area;
                    active
                        .window
                        .set_ime_cursor_area(PhysicalPosition::new(x, y), PhysicalSize::new(w, h));
                }
            }
        }
        if allowed == self.ime_allowed {
            return;
        }
        self.ime_allowed = allowed;
        if let Some(active) = &self.active {
            active.window.set_ime_allowed(allowed);
        }
        if !allowed {
            self.ime_state.on_disabled();
        }
    }

    /// Physical-pixel rect the IME candidate window should hug while a
    /// text surface owns typing: the open chat/command input strip, the
    /// sign editor's edit band, the focused widget's hit region (server
    /// address, world name/seed, FPS and join-code fields), or a bottom
    /// strip fallback so the popup never lands on the center crosshair.
    ///
    /// Every box is authored in vanilla GUI units and converted once
    /// through [`GuiSpace`] — `set_ime_cursor_area` takes *physical* pixels,
    /// so handing it the GUI-unit rectangle anchored the Fcitx5/IBus popup
    /// `gui_scale` times too low (off the bottom of the screen at scale 2+).
    pub(in crate::window) fn ime_cursor_area(&self) -> (i32, i32, u32, u32) {
        let (w, h) = self
            .active
            .as_ref()
            .map(|active| (active.size.width as i32, active.size.height as i32))
            .unwrap_or((0, 0));
        let source = if self.chat_bar.is_some() {
            ImeAnchorSource::ChatInput
        } else if self.ui.sign_editor.is_some() {
            ImeAnchorSource::SignEditor
        } else if let Some(rect) = self
            .ui
            .focused()
            .and_then(|id| self.ui.hit_regions.iter().find(|r| r.id == id))
            // Hit regions are already device pixels — the painter emitted
            // them through `Ctx::region`, so they need no scaling.
            .map(|region| region.rect)
        {
            ImeAnchorSource::Widget(rect)
        } else {
            ImeAnchorSource::Fallback
        };
        let gui_scale = ime_gui_scale(
            w,
            self.ui.effective_scale(h.max(1) as u32),
            self.ui.screen == Screen::InGameHud,
        );
        ime_anchor_device_rect(source, w, h, gui_scale).unwrap_or((0, 0, 1, 1))
    }

    /// Route committed text — an `Ime::Commit` string, a sanitized
    /// paste, or a test dispatch — into the active text surface and
    /// return the [`UiAction`]s the resulting `CharTyped` events
    /// produced. The chat bar consumes text directly (capped at
    /// vanilla's [`CHAT_FIELD_MAX_CHARS`]); UI fields go through
    /// `UiInputEvent::CharTyped` so each field's own filter and cap
    /// applies.
    pub(in crate::window) fn committed_text_actions(&mut self, text: &str) -> Vec<UiAction> {
        // A latched `Ctrl+A` is consumed here, before anything lands: the first
        // insert into a caret-less surface replaces its whole content, which is
        // `EditBox.selectAll` followed by a character.
        self.consume_select_all();
        // The sign-edit overlay outranks every other surface while open:
        // committed strings land on the active line verbatim (the model
        // strips control chars and caps the vanilla line length).
        if let Some(editor) = &mut self.ui.sign_editor {
            editor.insert_str(text);
            return Vec::new();
        }
        if let Some(bar) = &mut self.chat_bar {
            // Vanilla `EditBox.insertText` runs the whole string through
            // `StringUtil.filterText`, so a paste or IME commit drops the
            // section sign and every control char before they reach the
            // buffer.
            let room = CHAT_FIELD_MAX_CHARS.saturating_sub(bar.text().chars().count());
            let mut fed = false;
            for ch in text
                .chars()
                .filter(|c| is_allowed_chat_character(*c))
                .take(room)
            {
                bar.push_char(ch);
                fed = true;
            }
            if fed {
                self.refresh_chat_suggestions();
            }
            return Vec::new();
        }
        if let Some(book) = &mut self.book_editor {
            for ch in text.chars() {
                if matches!(ch, '\n' | '\r') {
                    book.newline();
                } else {
                    book.type_char(ch);
                }
            }
            return Vec::new();
        }
        if self
            .container_screen
            .as_ref()
            .is_some_and(|screen| screen.recipe_book_search_focused())
        {
            for ch in text.chars().filter(|c| !c.is_control()) {
                if let Some(book) = self
                    .container_screen
                    .as_mut()
                    .and_then(ContainerScreenState::recipe_book_mut)
                {
                    book.push_search_char(ch);
                }
            }
            return Vec::new();
        }
        if self
            .container_screen
            .as_ref()
            .is_some_and(|screen| screen.rename_focused)
        {
            let used = self
                .container_screen
                .as_ref()
                .map_or(0, |screen| screen.rename_text.chars().count());
            for ch in text
                .chars()
                .filter(|c| !c.is_control())
                .take(50usize.saturating_sub(used))
            {
                let action = self
                    .container_screen
                    .as_mut()
                    .and_then(|screen| screen.handle_rename_char(ch));
                if let Some(action) = action {
                    self.dispatch_workstation_action(action);
                }
            }
            return Vec::new();
        }
        if let Some(creative) = self
            .creative_inventory
            .as_mut()
            .filter(|state| state.tab == megu_ui::creative_screen::CreativeTab::Search)
        {
            let mut search = creative.search.clone();
            search.extend(text.chars().filter(|c| !c.is_control()));
            creative.set_search(search);
            return Vec::new();
        }
        // recipe overlay overlay search: the container keeps `Screen::InGameHud`
        // underneath, so `ui_wants_input` is false — the browser's
        // `CharTyped` arm owns the text surface instead.
        if self.ui.settings.qol.recipe_overlay_enabled
            && self.container_screen.is_some()
            && self.ui.recipe_browser.search_focused()
        {
            let (w, h) = self
                .active
                .as_ref()
                .map(|a| (a.size.width, a.size.height))
                .unwrap_or((0, 0));
            for ch in text.chars().filter(|c| !c.is_control()) {
                for action in self
                    .ui
                    .recipe_browser
                    .handle_input(UiInputEvent::CharTyped(ch), w, h)
                {
                    self.dispatch_recipe_browser_action(&action);
                }
            }
            return Vec::new();
        }
        if !self.ui_wants_input() {
            return Vec::new();
        }
        let mut actions = Vec::new();
        for ch in text.chars().filter(|c| !c.is_control()) {
            actions.extend(self.ui.handle_input(UiInputEvent::CharTyped(ch)));
        }
        actions
    }

    /// `Ctrl`/`Cmd`+`V`: pull the clipboard (system tool or the in-app
    /// fallback), sanitize it for a single-line field, and feed the
    /// result. Returns the actions the text produced.
    pub(in crate::window) fn clipboard_paste_actions(&mut self) -> Vec<UiAction> {
        let Some(raw) = self.clipboard.get_text() else {
            return Vec::new();
        };
        let text = crate::clipboard::sanitize_paste_text(&raw, true);
        if text.is_empty() {
            return Vec::new();
        }
        self.committed_text_actions(&text)
    }

    /// `Ctrl`/`Cmd`+`C`: copy the active text surface's selection to the OS
    /// clipboard (or the in-app fallback) and report which store took it.
    ///
    /// Vanilla `EditBox` copies the selected range; the chat bar keeps Megu's
    /// copy-the-draft behaviour when its caret is collapsed, and every other
    /// surface is a caret-less field whose whole content is the selection (see
    /// [`Self::text_surface_selection`]).
    pub(in crate::window) fn clipboard_copy(&mut self) {
        let Some(surface) = self.text_surface() else {
            return;
        };
        let Some(text) = self.text_surface_selection(surface) else {
            return;
        };
        match self.clipboard.set_text(&text) {
            ClipboardOutcome::System => self.status_line("Copied to clipboard"),
            ClipboardOutcome::Fallback => self.status_line("Copied (in-app buffer)"),
        }
    }

    /// Enter path of the chat bar — vanilla `ChatScreen.handleChatInput`:
    /// [`ZshCommandBar::submit`] normalizes the draft, clears the bar and
    /// records a non-empty line in recent chat, then the text goes out.
    /// Returns whether a message reached the server.
    pub(in crate::window) fn submit_chat_bar(&mut self) -> bool {
        let Some(bar) = &mut self.chat_bar else {
            return false;
        };
        let Some(message) = bar.submit() else {
            return false;
        };
        if let Some(live) = &mut self.live {
            live.send_chat(&message);
        }
        true
    }

    /// `Ctrl`/`Cmd`+`X`: vanilla `EditBox` cut — copy the selection, then
    /// delete it.
    ///
    /// On the chat bar a collapsed caret cuts nothing (`Ctrl+A` first is what
    /// turns the pair into "cut the whole line"), exactly like vanilla's
    /// `deleteSelected`-driven cut. The caret-less surfaces treat their whole
    /// content as the selection, so cut is their clear.
    pub(in crate::window) fn clipboard_cut(&mut self) {
        let Some(surface) = self.text_surface() else {
            return;
        };
        let text = if surface == TextSurface::ChatBar {
            self.chat_bar
                .as_ref()
                .and_then(|bar| bar.selected_text().map(str::to_owned))
        } else {
            self.text_surface_selection(surface)
        };
        let Some(text) = text else {
            return;
        };
        match self.clipboard.set_text(&text) {
            ClipboardOutcome::System => self.status_line("Cut to clipboard"),
            ClipboardOutcome::Fallback => self.status_line("Cut (in-app buffer)"),
        }
        if surface == TextSurface::ChatBar {
            if let Some(bar) = &mut self.chat_bar {
                bar.delete_selection();
            }
            self.refresh_chat_suggestions();
            return;
        }
        self.text_surface_clear(surface);
        self.text_select_all = None;
    }

    /// `Ctrl`/`Cmd`+`A`: vanilla `EditBox.selectAll`.
    ///
    /// The chat bar owns a real selection, so it selects in place. Every other
    /// surface has no caret and no selection range to store, so the selection is
    /// latched and consumed by the next insert
    /// ([`Self::consume_select_all`]): select-all then type replaces the field,
    /// and `Ctrl+C`/`Ctrl+X` already act on the whole field either way.
    fn clipboard_select_all(&mut self) {
        let Some(surface) = self.text_surface() else {
            return;
        };
        if surface == TextSurface::ChatBar {
            if let Some(bar) = &mut self.chat_bar {
                bar.select_all();
            }
            self.text_select_all = None;
            return;
        }
        self.text_select_all = Some(surface);
    }

    /// Consume a latched `Ctrl+A` ahead of an insert: the first character typed
    /// or pasted into a caret-less surface replaces its whole content, which is
    /// what `EditBox.selectAll` followed by a character does in vanilla.
    ///
    /// Self-healing: if focus moved to a different surface in between, the latch
    /// dies with the old surface instead of clearing the new one.
    fn consume_select_all(&mut self) {
        let Some(surface) = self.text_select_all.take() else {
            return;
        };
        if self.text_surface() == Some(surface) {
            self.text_surface_clear(surface);
        }
    }

    /// The text `Ctrl+C` / `Ctrl+X` act on for `surface`.
    ///
    /// The chat bar reports its real selection and falls back to the draft
    /// (Megu's long-standing copy-the-draft behaviour); every other surface is a
    /// caret-less field whose whole content is the selection. `None` when that
    /// text is empty, so a chord never overwrites the clipboard with nothing.
    fn text_surface_selection(&self, surface: TextSurface) -> Option<String> {
        use TextSurface as S;
        let text = match surface {
            S::ChatBar => {
                let bar = self.chat_bar.as_ref()?;
                bar.selected_text()
                    .unwrap_or_else(|| bar.text())
                    .to_owned()
            }
            S::SignEditor => {
                let editor = self.ui.sign_editor.as_ref()?;
                editor.lines()[editor.active_line()].clone()
            }
            S::BookEditor => {
                let book = self.book_editor.as_ref()?;
                if book.title_entry {
                    book.title.clone()
                } else {
                    book.pages.get(book.page).cloned().unwrap_or_default()
                }
            }
            S::ContainerRename => self.container_screen.as_ref()?.rename_text.clone(),
            S::RecipeBookSearch => self
                .container_screen
                .as_ref()?
                .recipe_book()
                .map(|book| book.search.clone())?,
            S::CreativeSearch => self.creative_inventory.as_ref()?.search.clone(),
            S::RecipeOverlaySearch | S::RecipeSearch => self.ui.recipe_browser.search.clone(),
            S::ModSearch => self.ui.mod_manager.search.clone(),
            S::FpsField => self.ui.fps_field_text().to_owned(),
            S::JoinField => self.ui.join_code_text.clone(),
            S::WorldNameField => self.ui.singleplayer.new_name.clone(),
            S::WorldSeedField => self.ui.singleplayer.seed_text.clone(),
            S::ServerAddressField => self.ui.multiplayer.address_text.clone(),
            S::CommandBlockField => self.ui.command_block.command.clone(),
            S::StructureBlockField => {
                if self.ui.structure_block.seed_field_active() {
                    self.ui.structure_block.seed.clone()
                } else {
                    self.ui.structure_block.name.clone()
                }
            }
            S::JigsawBlockField => match self.ui.jigsaw_block.focused_field() {
                Some(megu_ui::state::JigsawField::TargetPool) => {
                    self.ui.jigsaw_block.target_pool.clone()
                }
                Some(megu_ui::state::JigsawField::Name) => self.ui.jigsaw_block.name.clone(),
                Some(megu_ui::state::JigsawField::Target) => self.ui.jigsaw_block.target.clone(),
                Some(megu_ui::state::JigsawField::FinalState) => {
                    self.ui.jigsaw_block.final_state.clone()
                }
                None => String::new(),
            },
        };
        (!text.is_empty()).then_some(text)
    }

    /// Delete `surface`'s whole content — the "delete the selection" half of
    /// `Ctrl+X`, and what a latched `Ctrl+A` clears before the next insert.
    ///
    /// Every branch goes through the surface's own editing API where one exists,
    /// so its wrapping, caps and validation still apply. The caret-less UI
    /// fields delete through `UiInputEvent::KeyPressed(UiKey::Backspace)` — the
    /// exact path their `Backspace` key uses — because their text is private to
    /// `UiState`.
    fn text_surface_clear(&mut self, surface: TextSurface) {
        use TextSurface as S;
        match surface {
            S::ChatBar => {
                if let Some(bar) = &mut self.chat_bar {
                    bar.set_text("");
                }
                self.refresh_chat_suggestions();
            }
            S::SignEditor => self.clear_sign_editor_line(),
            S::BookEditor => {
                if let Some(book) = self.book_editor.as_mut() {
                    if !book.is_read_only() {
                        let page = book.page;
                        if book.title_entry {
                            book.title.clear();
                        } else if let Some(text) = book.pages.get_mut(page) {
                            text.clear();
                        }
                    }
                }
            }
            S::ContainerRename => {
                let action = self
                    .container_screen
                    .as_mut()
                    .and_then(|screen| screen.set_rename_text(""));
                if let Some(action) = action {
                    self.dispatch_workstation_action(action);
                }
            }
            S::CreativeSearch => {
                if let Some(creative) = &mut self.creative_inventory {
                    creative.set_search(String::new());
                }
            }
            S::RecipeBookSearch => {
                if let Some(book) = self
                    .container_screen
                    .as_mut()
                    .and_then(ContainerScreenState::recipe_book_mut)
                {
                    book.set_search(String::new());
                }
            }
            S::RecipeOverlaySearch | S::RecipeSearch | S::ModSearch => {
                self.clear_delegated_search(surface);
            }
            S::FpsField
            | S::JoinField
            | S::WorldNameField
            | S::WorldSeedField
            | S::ServerAddressField
            | S::CommandBlockField
            | S::StructureBlockField
            | S::JigsawBlockField => {
                let len = match surface {
                    S::FpsField => self.ui.fps_field_text().chars().count(),
                    S::JoinField => self.ui.join_code_text.chars().count(),
                    S::WorldNameField => self.ui.singleplayer.new_name.chars().count(),
                    S::WorldSeedField => self.ui.singleplayer.seed_text.chars().count(),
                    S::CommandBlockField => self.ui.command_block.command.chars().count(),
                    S::StructureBlockField => {
                        if self.ui.structure_block.seed_field_active() {
                            self.ui.structure_block.seed.chars().count()
                        } else {
                            self.ui.structure_block.name.chars().count()
                        }
                    }
                    S::JigsawBlockField => match self.ui.jigsaw_block.focused_field() {
                        Some(megu_ui::state::JigsawField::TargetPool) => {
                            self.ui.jigsaw_block.target_pool.chars().count()
                        }
                        Some(megu_ui::state::JigsawField::Name) => {
                            self.ui.jigsaw_block.name.chars().count()
                        }
                        Some(megu_ui::state::JigsawField::Target) => {
                            self.ui.jigsaw_block.target.chars().count()
                        }
                        Some(megu_ui::state::JigsawField::FinalState) => {
                            self.ui.jigsaw_block.final_state.chars().count()
                        }
                        None => 0,
                    },
                    _ => self.ui.multiplayer.address_text.chars().count(),
                };
                for _ in 0..len {
                    let actions = self
                        .ui
                        .handle_input(UiInputEvent::KeyPressed(UiKey::Backspace));
                    for action in actions {
                        self.dispatch_ui_action(&action);
                    }
                }
            }
        }
    }

    /// Clear a delegated search field by replaying `Backspace` through its own
    /// model, so the model's own view reset (`after_view_change`: selection and
    /// grid scroll back to the top) runs per character instead of being skipped
    /// by a raw `String::clear`.
    ///
    /// The bound is `SEARCH_CLEAR_MAX_STEPS` rather than the string length
    /// because the mod manager's active query is private (`active_query_mut`): a
    /// `Backspace` on an empty query is its documented no-op, so a few extra
    /// presses cannot damage state.
    fn clear_delegated_search(&mut self, surface: TextSurface) {
        let (w, h) = self
            .active
            .as_ref()
            .map(|a| (a.size.width, a.size.height))
            .unwrap_or((0, 0));
        for _ in 0..SEARCH_CLEAR_MAX_STEPS {
            let empty = match surface {
                TextSurface::ModSearch => {
                    self.ui.mod_manager.search.is_empty()
                        && self.ui.mod_manager.browse_query.is_empty()
                }
                _ => self.ui.recipe_browser.search.is_empty(),
            };
            if empty {
                break;
            }
            match surface {
                // `UiState::handle_input` owns the routing for the mod manager
                // screen, so the key goes through the same seam the user's
                // Backspace does.
                TextSurface::ModSearch => {
                    let actions = self
                        .ui
                        .handle_input(UiInputEvent::KeyPressed(UiKey::Backspace));
                    for action in actions {
                        self.dispatch_ui_action(&action);
                    }
                }
                _ => {
                    let actions = self.ui.recipe_browser.handle_input(
                        UiInputEvent::KeyPressed(UiKey::Backspace),
                        w,
                        h,
                    );
                    for action in &actions {
                        self.dispatch_recipe_browser_action(action);
                    }
                }
            }
        }
    }

    /// Clear the sign editor's active line through its public caret API: jump the
    /// caret to the end (`move_right` clamps at the line length), then delete
    /// back to the start. `SignEditorState` exposes no line setter, and this is
    /// the exact sequence a user performs.
    fn clear_sign_editor_line(&mut self) {
        let Some(editor) = self.ui.sign_editor.as_mut() else {
            return;
        };
        let len = editor.lines()[editor.active_line()].chars().count();
        for _ in 0..len {
            editor.move_right();
        }
        for _ in 0..len {
            editor.backspace();
        }
    }

    /// `true` when `text` echoes the `Ime::Commit` delivered moments
    /// ago — some platforms report the same committed string again as
    /// `KeyEvent.text`, which would double-insert. The first matching
    /// echo is swallowed and cleared so only one suppression happens.
    pub(in crate::window) fn swallow_ime_echo(&mut self, text: &str) -> bool {
        let echo = self
            .last_ime_commit
            .as_ref()
            .is_some_and(|(committed, when)| {
                committed == text && when.elapsed() < Duration::from_millis(50)
            });
        if echo {
            self.last_ime_commit = None;
        }
        echo
    }

    /// `WindowEvent::Ime` state update, factored so tests can drive it
    /// without an `ActiveEventLoop`: transitions `ime_state` on
    /// `Enabled`/`Preedit`/`Disabled`, and on `Commit` clears the preedit
    /// and returns the committed string for
    /// [`committed_text_actions`](Self::committed_text_actions) — the
    /// same route `Key::Character` text takes, so multi-byte Japanese
    /// output is never dropped. The commit is also latched for the
    /// `KeyEvent.text` echo swallow. `None` means nothing to insert.
    pub(in crate::window) fn on_ime_event(&mut self, ime: Ime) -> Option<String> {
        match ime {
            Ime::Enabled => {
                self.ime_state.on_enabled();
                None
            }
            Ime::Disabled => {
                self.ime_state.on_disabled();
                None
            }
            Ime::Preedit(text, cursor) => {
                self.ime_state.on_preedit(text, cursor);
                None
            }
            Ime::Commit(text) => {
                let committed = self.ime_state.on_commit(text);
                if committed.is_empty() {
                    None
                } else {
                    self.last_ime_commit = Some((committed.clone(), Instant::now()));
                    Some(committed)
                }
            }
        }
    }

    /// Recompute the chat bar's `/` suggestions through the session's
    /// `CommandDispatcher` (`complete_suggestions`); plain chat gets none.
    pub(in crate::window) fn refresh_chat_suggestions(&mut self) {
        self.chat_suggestions.clear();
        let (Some(bar), Some(live)) = (&self.chat_bar, &self.live) else {
            return;
        };
        let text = bar.text();
        let Some(input) = text.strip_prefix('/') else {
            return;
        };
        let cursor = bar.cursor().saturating_sub(1);
        if let Ok(suggestions) = live.commands.complete_suggestions(input, cursor) {
            for index in 0..suggestions.len() {
                if let Some(item) = suggestions.get(index) {
                    self.chat_suggestions.push(item.to_string());
                }
            }
        }
    }

    /// Route a key event into the open chat bar.
    ///
    /// Mirrors vanilla 1.21.1 `ChatScreen.keyPressed`: the suggestion list
    /// answers first (arrows move its highlight, `Tab` opens/applies/cycles,
    /// `Escape` only closes the list), then the editing keys, then
    /// `Enter` (normalize + send), `Escape` (close without sending) and
    /// `Up`/`Down` (history recall with draft preservation).
    pub(in crate::window) fn chat_bar_key(&mut self, event: &winit::event::KeyEvent, event_loop: &ActiveEventLoop) {
        // Shift presses/releases must track even through the early
        // release-return so Shift+Tab cycles completions backwards.
        if matches!(
            event.physical_key,
            PhysicalKey::Code(KeyCode::ShiftLeft | KeyCode::ShiftRight)
        ) {
            self.chat_shift_held = event.state == ElementState::Pressed;
            return;
        }
        if event.state != ElementState::Pressed {
            return;
        }
        // Editing chords reach the chat bar before the per-key match:
        // `Ctrl`/`Cmd`+`V` pastes sanitized single-line text, `+C` copies the
        // draft, `+X` cuts the selection, `+A` selects the whole line — and
        // none of them leaks a control char into the buffer. The shared router
        // is the same one every other surface uses, so the four chords cannot
        // drift apart again.
        if let PhysicalKey::Code(code) = event.physical_key {
            if self.clipboard_chord(code, event.state) {
                self.handle_clipboard_chord(code, event_loop);
                return;
            }
        }
        let control = control_held(self.gui_modifiers, self.modifiers);
        let mut close = false;
        match event.physical_key {
            PhysicalKey::Code(KeyCode::Escape) => {
                // Vanilla closes the suggestion list first and keeps the
                // screen (and the typed line) alive.
                match self.chat_bar.as_mut() {
                    Some(bar) if bar.completion_menu_active() => {
                        bar.close_completion();
                        self.refresh_chat_suggestions();
                    }
                    _ => close = true,
                }
            }
            PhysicalKey::Code(KeyCode::Enter) | PhysicalKey::Code(KeyCode::NumpadEnter) => {
                self.submit_chat_bar();
                close = true;
            }
            PhysicalKey::Code(KeyCode::Backspace) => {
                if let Some(bar) = &mut self.chat_bar {
                    if control {
                        bar.delete_word_backward();
                    } else {
                        bar.delete_backward();
                    }
                }
                self.refresh_chat_suggestions();
            }
            PhysicalKey::Code(KeyCode::Delete) => {
                if let Some(bar) = &mut self.chat_bar {
                    if control {
                        bar.delete_word_forward();
                    } else {
                        bar.delete_forward();
                    }
                }
                self.refresh_chat_suggestions();
            }
            PhysicalKey::Code(KeyCode::Tab) => {
                if let Some(bar) = &mut self.chat_bar {
                    // Slash-commands ask the server first
                    // (`command_suggestion` C2S) — the reply lands as
                    // `command_suggestions` and replaces the menu when its
                    // transaction id matches the pending request. Local
                    // completion still answers immediately so Tab never
                    // stalls on latency.
                    let applying_selected =
                        bar.completion_menu_active() && !bar.suggestions_applied();
                    if bar.text().starts_with('/') && !applying_selected {
                        if let Some(live) = &mut self.live {
                            self.pending_suggestion_tx =
                                live.request_command_suggestion(bar.text());
                        }
                    }
                    bar.tab_suggestions(!self.chat_shift_held);
                }
            }
            PhysicalKey::Code(KeyCode::ArrowLeft) => {
                if let Some(bar) = &mut self.chat_bar {
                    if control {
                        bar.move_cursor_word_left();
                    } else {
                        bar.move_cursor_left();
                    }
                }
            }
            PhysicalKey::Code(KeyCode::ArrowRight) => {
                if let Some(bar) = &mut self.chat_bar {
                    if control {
                        bar.move_cursor_word_right();
                    } else {
                        bar.move_cursor_right();
                    }
                }
            }
            PhysicalKey::Code(KeyCode::ArrowUp) => {
                match self.chat_bar.as_mut() {
                    // Vanilla: an open list takes Up/Down for its own
                    // highlight and only writes the entry on Tab.
                    Some(bar) if bar.completion_menu_active() => {
                        bar.move_completion_selection(-1);
                    }
                    Some(bar) => {
                        bar.history_previous();
                        self.refresh_chat_suggestions();
                    }
                    None => {}
                }
            }
            PhysicalKey::Code(KeyCode::ArrowDown) => match self.chat_bar.as_mut() {
                Some(bar) if bar.completion_menu_active() => {
                    bar.move_completion_selection(1);
                }
                Some(bar) => {
                    bar.history_next();
                    self.refresh_chat_suggestions();
                }
                None => {}
            },
            PhysicalKey::Code(KeyCode::Home) => {
                if let Some(bar) = &mut self.chat_bar {
                    bar.move_cursor_home();
                }
            }
            PhysicalKey::Code(KeyCode::End) => {
                if let Some(bar) = &mut self.chat_bar {
                    bar.move_cursor_end();
                }
            }
            _ => {
                if let Some(text) = &event.text {
                    if !self.swallow_ime_echo(text) {
                        for action in self.committed_text_actions(text) {
                            self.apply_ui_action(&action, event_loop);
                        }
                    }
                    self.refresh_chat_suggestions();
                }
            }
        }
        if close {
            self.chat_bar = None;
            self.chat_suggestions.clear();
            self.pending_suggestion_tx = None;
            self.maybe_regrab();
        }
        sync_chat_input_hud(
            &mut self.ui.hud.chat_input,
            self.chat_bar.as_ref(),
            self.ui.settings.zsh_command_bar,
        );
    }

    /// Fold the live session's server-driven completion channels into
    /// the open chat bar: a `command_suggestions` reply whose
    /// `transaction_id` matches the pending request replaces the bar's
    /// menu verbatim; `custom_chat_completions` re-seeds the word set on
    /// every revision. Cooldowns tick at 20 Hz on the frame clock.
    pub(in crate::window) fn sync_chat_completion_state(&mut self, dt: f32) {
        let Some(live) = &mut self.live else {
            return;
        };
        if live.command_suggestions_rev != self.seen_suggestions_rev {
            self.seen_suggestions_rev = live.command_suggestions_rev;
            if let Some(reply) = &live.command_suggestions {
                if Some(reply.transaction_id) == self.pending_suggestion_tx {
                    if let Some(bar) = &mut self.chat_bar {
                        if bar.apply_server_suggestions(
                            reply.start.max(0) as usize,
                            reply.length.max(0) as usize,
                            &reply.matches,
                        ) {
                            self.chat_suggestions = reply.matches.clone();
                        }
                    }
                }
            }
        }
        if live.custom_chat_completions_rev != self.seen_completions_rev {
            self.seen_completions_rev = live.custom_chat_completions_rev;
            if let Some(bar) = &mut self.chat_bar {
                bar.set_custom_chat_completions(live.custom_chat_completions.iter().cloned());
            }
        }
        // Cooldowns decrement on the client tick (20 Hz), not per frame.
        self.cooldown_tick_accum = (self.cooldown_tick_accum + dt).min(1.0);
        while self.cooldown_tick_accum >= 0.05 {
            self.cooldown_tick_accum -= 0.05;
            live.tick_item_cooldowns();
            // `options.chatDelay` drains against the same 20 Hz clock:
            // vanilla's `ChatComponent` releases a queued line when
            // `chatDelay * 20` ticks have passed since it arrived.
            self.ui.chat_session.advance_display_clock(1);
        }
    }

    /// Lift the server's pending `open_sign_editor` instruction into
    /// `ui.sign_editor`: the overlay takes over keyboard + IME input like
    /// the chat bar does. Called after `live.poll` each frame.
    pub(in crate::window) fn sync_sign_editor(&mut self) {
        let pending = self
            .live
            .as_mut()
            .and_then(|live| live.take_pending_sign_editor());
        let Some((pos, is_front)) = pending else {
            return;
        };
        // A fresh editor replaces the chat bar and drops every held
        // movement key so WASD can't leak into the session while typing.
        self.chat_bar = None;
        self.chat_suggestions.clear();
        self.keys = Keys::default();
        if let Some(event) = self.input_router.release_held_keys() {
            self.apply_window_input(event);
        }
        let initial = self
            .live
            .as_ref()
            .and_then(|live| live.world.block_entities.get(&[pos.0, pos.1, pos.2]))
            .and_then(|entity| WireReader::new(&entity.nbt_bytes).read_nbt().ok())
            .and_then(|nbt| sign_face_lines(&nbt, is_front));
        self.ui.sign_editor = Some(SignEditorState::new(
            pos,
            is_front,
            initial.unwrap_or_default(),
        ));
        self.set_cursor_grab(false);
        self.update_ime();
    }

    /// Route a key event into the open sign editor: arrows/editing keys
    /// drive [`SignEditorState`], Enter advances a line (closing on the
    /// last, like vanilla's sign screen), Escape closes and saves exactly
    /// like Done, the `Ctrl`/`Cmd` clipboard chords paste/copy, and all
    /// other text feeds [`Self::committed_text_actions`] (Japanese text
    /// also arrives via `WindowEvent::Ime::Commit`).
    pub(in crate::window) fn sign_editor_key(&mut self, event: &winit::event::KeyEvent, event_loop: &ActiveEventLoop) {
        if event.state != ElementState::Pressed {
            return;
        }
        // The sign editor gets the same four chords as every other surface:
        // they act on the active line (`Ctrl+C`/`Ctrl+X` on a caret-less line
        // take the whole line, `Ctrl+A` latches the replace-on-next-insert).
        if let PhysicalKey::Code(code) = event.physical_key {
            if self.clipboard_chord(code, event.state) {
                self.handle_clipboard_chord(code, event_loop);
                return;
            }
        }
        let mut close = false;
        let mut save = false;
        match event.physical_key {
            PhysicalKey::Code(KeyCode::Escape) => close = true,
            PhysicalKey::Code(KeyCode::Enter) | PhysicalKey::Code(KeyCode::NumpadEnter) => {
                if let Some(editor) = &mut self.ui.sign_editor {
                    close = editor.enter();
                    save = close;
                }
            }
            PhysicalKey::Code(KeyCode::Backspace) => {
                if let Some(editor) = &mut self.ui.sign_editor {
                    editor.backspace();
                }
            }
            PhysicalKey::Code(KeyCode::ArrowUp) => {
                if let Some(editor) = &mut self.ui.sign_editor {
                    editor.move_up();
                }
            }
            PhysicalKey::Code(KeyCode::ArrowDown) => {
                if let Some(editor) = &mut self.ui.sign_editor {
                    editor.move_down();
                }
            }
            PhysicalKey::Code(KeyCode::ArrowLeft) => {
                if let Some(editor) = &mut self.ui.sign_editor {
                    editor.move_left();
                }
            }
            PhysicalKey::Code(KeyCode::ArrowRight) => {
                if let Some(editor) = &mut self.ui.sign_editor {
                    editor.move_right();
                }
            }
            _ => {
                // Typed text — an `Ime::Commit` echo is swallowed so a
                // composed string can never insert twice.
                if let Some(text) = &event.text {
                    if !self.swallow_ime_echo(text) {
                        for action in self.committed_text_actions(text) {
                            self.apply_ui_action(&action, event_loop);
                        }
                    }
                }
            }
        }
        if close {
            self.finish_sign_editor(save);
        }
    }

    /// Close the sign editor and ship the result: vanilla's sign screen
    /// sends `sign_update` on every exit path (Done, Enter on the last
    /// line and Escape alike), then the pointer + IME return to gameplay
    /// state.
    pub(in crate::window) fn finish_sign_editor(&mut self, save: bool) {
        let Some(editor) = self.ui.sign_editor.take() else {
            return;
        };
        if should_send_sign_update(save) {
            if let Some(live) = &mut self.live {
                live.send_update_sign(editor.pos, editor.is_front, editor.lines().clone());
            }
        }
        self.update_ime();
        self.maybe_regrab();
    }

    /// Logical-px pointer position for the chat scrollback tooltip, `None`
    /// while the chat bar is closed (the scrollback is not interactive then).
    pub(in crate::window) fn chat_hover_pointer(&self) -> Option<[i32; 2]> {
        self.chat_bar.as_ref()?;
        let active = self.active.as_ref()?;
        let (w, h) = (active.size.width, active.size.height);
        let space = GuiSpace::from_physical(w as f32, h as f32, self.ui.effective_scale(h))?;
        let (x, y) = space.to_logical_point(self.mouse_pos.0, self.mouse_pos.1);
        Some([x, y])
    }

    /// Vanilla `Screen.handleComponentClicked` / `ChatScreen.mouseClicked` on
    /// the chat scrollback.
    ///
    /// Shift+click with an `insertion` inserts that text into the input box
    /// (and stops there, exactly like Vanilla). Otherwise a `clickEvent` acts:
    /// `run_command` goes to the server, `suggest_command` replaces the draft,
    /// `copy_to_clipboard` fills the clipboard, and `open_url` — only after the
    /// scheme gate in [`megu_ui::hud_widgets::chat_open_url_allowed`] — goes to
    /// the OS browser. Returns whether a component action consumed the click.
    pub(in crate::window) fn chat_component_click(&mut self, shift: bool) -> bool {
        let Some(active) = self.active.as_ref() else {
            return false;
        };
        let (w, h) = (active.size.width, active.size.height);
        let Some(space) = GuiSpace::from_physical(w as f32, h as f32, self.ui.effective_scale(h))
        else {
            return false;
        };
        let (x, y) = space.to_logical_point(self.mouse_pos.0, self.mouse_pos.1);
        let (lw, lh) = space.logical_size();
        let Some(hit) = megu_ui::layout::chat_span_at(&self.ui, lw as i32, lh as i32, x, y) else {
            return false;
        };
        let Some(span) = self
            .ui
            .hud
            .chat_input
            .screen_lines
            .get(hit.line_index)
            .and_then(|line| line.spans.get(hit.span_index))
            .cloned()
        else {
            return false;
        };
        if shift {
            if let Some(insertion) = span.insertion.clone() {
                self.chat_bar_insert(&insertion);
                return true;
            }
        }
        let Some(click) = span.click else {
            return false;
        };
        match click {
            megu_ui::hud_widgets::ChatClickEvent::RunCommand(command) => {
                // Vanilla sends `ServerboundChatCommandPacket`; this session's
                // `send_chat_message` picks the command packet from the `/`.
                let message = if command.starts_with('/') {
                    command
                } else {
                    format!("/{command}")
                };
                if let Some(live) = self.live.as_mut() {
                    live.send_chat(&message);
                }
            }
            megu_ui::hud_widgets::ChatClickEvent::SuggestCommand(command) => {
                self.chat_bar_set_text(&command);
            }
            megu_ui::hud_widgets::ChatClickEvent::CopyToClipboard(text) => {
                match self.clipboard.set_text(&text) {
                    ClipboardOutcome::System => self.status_line("Copied to clipboard"),
                    ClipboardOutcome::Fallback => self.status_line("Copied (in-app buffer)"),
                }
            }
            megu_ui::hud_widgets::ChatClickEvent::OpenUrl(url) => {
                if megu_ui::hud_widgets::chat_open_url_allowed(&url) {
                    if let Err(error) = open_url(&url) {
                        self.status_line(format!("Could not open the link: {error}"));
                    }
                } else {
                    // A server controls this string: an unsafe scheme is refused
                    // out loud instead of being opened or silently dropped.
                    self.status_line("Blocked a chat link with an unsafe scheme".to_string());
                }
            }
        }
        true
    }

    /// Replace the chat-bar draft (`suggest_command`) with the caret at the end.
    fn chat_bar_set_text(&mut self, text: &str) {
        if let Some(bar) = self.chat_bar.as_mut() {
            bar.set_text(text);
            bar.move_cursor_end();
            self.refresh_chat_suggestions();
        }
    }

    /// Insert text at the chat bar's caret (`insertion`).
    fn chat_bar_insert(&mut self, text: &str) {
        if let Some(bar) = self.chat_bar.as_mut() {
            bar.insert_str(text);
            self.refresh_chat_suggestions();
        }
    }
}
