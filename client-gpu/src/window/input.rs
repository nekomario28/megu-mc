// SPDX-License-Identifier: LGPL-3.0-or-later
//! Input routing: key/mouse bindings, the mod keybind seam and the world interaction (attack/use/pick) flow.

use super::*;

/// Next latch value for a rebindable hold action, honouring vanilla's
/// `Options.toggleCrouch` / `Options.toggleSprint` modes.
///
/// Vanilla switches the `KeyMapping` between `HOLD` and `TOGGLE`: in toggle
/// mode a *press* flips the state and the matching *release* is ignored, while
/// hold mode tracks the key directly. The caller emits the
/// `player_command` edge from the returned value, so both modes share one
/// transition site.
pub(in crate::window) fn latched_key_state(current: bool, pressed: bool, toggle_mode: bool) -> bool {
    if toggle_mode {
        if pressed {
            !current
        } else {
            current
        }
    } else {
        pressed
    }
}

/// Display-independent output of the Minecraft keyboard bindings.
#[derive(Clone, Debug, PartialEq)]
pub enum WindowInputEvent {
    DebugChord(DebugChordAction),
    SetDebugOverlayVisible(bool),
    SelectHotbar(u8),
    SwapOffhand,
    DropItem {
        entire_stack: bool,
    },
    OpenInventory,
    OpenChat {
        slash_prefill: bool,
    },
    SetTabListVisible(bool),
    SortInventory,
    OpenAdvancements,
    /// recipe-browser-style hover hotkey resolved from `R`/`U`/`W` while a container
    /// surface is up — opens the recipe browser focused on the hovered
    /// stack (no-op when nothing resolvable is under the cursor).
    RecipeBrowserFocus(RecipeFocus),
}

/// Every action one physical input fires, resolved from the live
/// [`ClientSettings`] binding model.
///
/// This is the single dispatch seam for keyboard *and* mouse input. The
/// device only names an `InputBinding` (`KeyW`, `Mouse4`, `Unbound`); which
/// action that input drives is owned by
/// [`ClientSettings::action_binding`], and this type is the resolved answer
/// for one event.
///
/// There is deliberately no raw-key fallback. That fallback was the ghost-key
/// defect: `remap_bound_key` ended in `.unwrap_or(code)`, so a player who
/// rebound `key.forward` from `W` to `I` still walked forward on `W`, and an
/// action bound to `Unbound` still fired on its old default key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BoundInputs {
    actions: Vec<BoundAction>,
}

impl BoundInputs {
    /// Resolve one physical input in `context`.
    pub fn resolve(settings: &ClientSettings, input: &str, context: KeyContext) -> Self {
        Self {
            actions: settings.actions_for_physical_input(input, context),
        }
    }

    /// Resolve one physical input for the window's interactive input domain:
    /// the in-game world and the GUI screens this host routes through the same
    /// `handle_key` body.
    ///
    /// Both declared domains are queried because vanilla's `KeyMapping` click
    /// counts are device- and screen-agnostic — `KeyboardHandler` sets them
    /// before `Minecraft.handleKeybinds` consumes them, and container screens
    /// additionally match `Options.keyHotbarSlots` themselves — so an
    /// in-game-context binding and a GUI-context binding really do compete for
    /// the same physical input here.
    pub fn resolve_interactive(settings: &ClientSettings, input: &str) -> Self {
        let mut actions = settings.actions_for_physical_input(input, KeyContext::InGame);
        for action in settings.actions_for_physical_input(input, KeyContext::Gui) {
            if !actions.contains(&action) {
                actions.push(action);
            }
        }
        Self { actions }
    }

    /// Whether this input fires `action`.
    pub fn has(&self, action: VanillaAction) -> bool {
        self.actions
            .iter()
            .any(|bound| matches!(bound, BoundAction::Vanilla(known) if *known == action))
    }

    /// Nothing bound to this input.
    pub fn is_empty(&self) -> bool {
        self.actions.is_empty()
    }

    /// Hotbar slot this input selects, `0..=8`, from `key.hotbar.1..9`.
    pub fn hotbar_slot(&self) -> Option<u8> {
        const HOTBAR: [VanillaAction; 9] = [
            VanillaAction::Hotbar1,
            VanillaAction::Hotbar2,
            VanillaAction::Hotbar3,
            VanillaAction::Hotbar4,
            VanillaAction::Hotbar5,
            VanillaAction::Hotbar6,
            VanillaAction::Hotbar7,
            VanillaAction::Hotbar8,
            VanillaAction::Hotbar9,
        ];
        HOTBAR
            .iter()
            .position(|action| self.has(*action))
            .map(|slot| slot as u8)
    }

    /// Mod `KeyMapping`s this input fires, as `(translation_key, mod_id)`.
    pub fn mod_actions(&self) -> impl Iterator<Item = (&str, &str)> + '_ {
        self.actions.iter().filter_map(|bound| match bound {
            BoundAction::Mod {
                translation_key,
                mod_id,
            } => Some((translation_key.as_str(), mod_id.as_str())),
            BoundAction::Vanilla(_) => None,
        })
    }
}

/// One bound mod `KeyMapping` press, forwarded from the input seam.
///
/// The window is the only place that sees a physical press, so it is the only
/// place that can turn `key.zzzmod.fly` into an event a mod bridge can act on.
/// The press joins the host's mod-keybind press queue and the F3 debug log; the
/// mod bridge owns what happens next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModKeybindPress {
    /// Namespace of the mod that registered the mapping (`zzzmod`).
    pub mod_id: String,
    /// Canonical translation key the mod registered (`key.zzzmod.fly`).
    pub translation_key: String,
    /// Physical input that fired it, in canonical `InputBinding` spelling
    /// (`KeyG`, `Mouse4`).
    pub input: String,
}

/// Bound mod keybind presses retained for the mod bridge — a press backlog
/// must not grow without bound while nothing drains it.
pub(in crate::window) const MOD_KEYBIND_PRESS_LIMIT: usize = 256;

/// Host hook that extracts the `KeyMapping`s the given mod JARs register.
///
/// `mod-adapter-core::extract_jar_key_mappings` is the owner of that scan; this
/// alias is the boundary the window consumes it through, because this crate has
/// no edge to that crate (see [`GpuApp::mod_keybind_provider`]).
pub type ModKeybindProvider =
    fn(&[std::path::PathBuf]) -> Vec<megu_ui::qol_helpers::ModKeybindDescriptor>;

/// Vanilla `Screen.hasControlDown()`: the real Control key.
///
/// The old dispatch passed `self.keys.sprint` for this argument, which made
/// `key.sprint`'s binding (a rebindable action) decide whether `key.drop`
/// dropped the whole stack. Control is a modifier, not a binding.
pub(in crate::window) fn control_held(gui_modifiers: u8, modifiers: ModifiersState) -> bool {
    gui_modifiers & 12 != 0
        || modifiers.control_key()
        || (cfg!(target_os = "macos") && modifiers.super_key())
}

/// Vanilla `Screen.hasShiftDown()`: the real Shift key.
pub(in crate::window) fn shift_held(gui_modifiers: u8, modifiers: ModifiersState) -> bool {
    gui_modifiers & 3 != 0 || modifiers.shift_key()
}

/// The configured `[keys]` input of `action`, read from the player's settings.
///
/// [`ClientSettings::action_binding`] owns the same mapping for the model's
/// callers (the Controls list, `options.txt`, `actions_for_physical_input`);
/// this is the window's own read of the slot, because the window owns the
/// physical input name and the surfaces these actions open — the chat bar
/// (`key.chat`, `key.command`), the camera controller (`key.togglePerspective`)
/// and the inventory sorter (`key.sort_inventory`). `None` for an action newer
/// than the `[keys]` struct: those live in `extra_keybinds` and stay on the
/// [`BoundInputs`] model.
///
/// The `every_legacy_keys_slot_agrees_with_the_model` test pins this read to
/// `ClientSettings::action_binding`, so the two can never drift.
pub(in crate::window) fn configured_key(settings: &ClientSettings, action: VanillaAction) -> Option<&str> {
    let keys = &settings.keys;
    Some(match action {
        VanillaAction::Forward => keys.forward.as_str(),
        VanillaAction::Back => keys.back.as_str(),
        VanillaAction::Left => keys.left.as_str(),
        VanillaAction::Right => keys.right.as_str(),
        VanillaAction::Jump => keys.jump.as_str(),
        VanillaAction::Sneak => keys.sneak.as_str(),
        VanillaAction::Sprint => keys.sprint.as_str(),
        VanillaAction::Inventory => keys.inventory.as_str(),
        VanillaAction::Drop => keys.drop.as_str(),
        VanillaAction::SwapOffhand => keys.swap_offhand.as_str(),
        VanillaAction::Chat => keys.chat.as_str(),
        VanillaAction::Command => keys.command.as_str(),
        VanillaAction::Zoom => keys.zoom.as_str(),
        VanillaAction::CameraToggle => keys.camera_toggle.as_str(),
        VanillaAction::Fullscreen => keys.fullscreen.as_str(),
        VanillaAction::Advancements => keys.advancements.as_str(),
        VanillaAction::SortInventory => keys.sort_inventory.as_str(),
        VanillaAction::Attack
        | VanillaAction::UseItem
        | VanillaAction::PickBlock
        | VanillaAction::Hotbar1
        | VanillaAction::Hotbar2
        | VanillaAction::Hotbar3
        | VanillaAction::Hotbar4
        | VanillaAction::Hotbar5
        | VanillaAction::Hotbar6
        | VanillaAction::Hotbar7
        | VanillaAction::Hotbar8
        | VanillaAction::Hotbar9
        | VanillaAction::PlayerList
        | VanillaAction::Screenshot
        | VanillaAction::SmoothCamera
        | VanillaAction::SpectatorOutlines => return None,
    })
}

/// Whether the player's configured binding of `action` names the physical
/// `input` — vanilla `KeyMapping.key` compared to `KeyboardHandler`'s key.
pub(in crate::window) fn configured_key_fires(settings: &ClientSettings, action: VanillaAction, input: &str) -> bool {
    configured_key(settings, action)
        .is_some_and(|binding| normalize_input_name(binding) == normalize_input_name(input))
}

/// Seed the declared default of every registered mod `KeyMapping` into the
/// binding model.
///
/// A vanilla `KeyMapping` always has a current key — its declared default until
/// the player changes it — and dispatch reads the model's binding map, so a
/// registered row alone would show a key in the Controls list that never fires.
/// An existing value (the player's own, or one loaded from the settings file)
/// always wins.
pub(in crate::window) fn register_mod_keybind_defaults(
    ui: &mut UiSettings,
    descriptors: &[megu_ui::qol_helpers::ModKeybindDescriptor],
) {
    for descriptor in descriptors {
        ui.extra_keybinds
            .entry(descriptor.translation_key.clone())
            .or_insert_with(|| descriptor.default_key.clone());
    }
}

/// Canonical [`InputBinding`] name of a mouse button — the same spelling the
/// Key Binds capture path stores.
pub(in crate::window) fn mouse_button_input_name(button: MouseButton) -> &'static str {
    match button {
        MouseButton::Left => "MouseLeft",
        MouseButton::Right => "MouseRight",
        MouseButton::Middle => "MouseMiddle",
        MouseButton::Back => "Mouse4",
        MouseButton::Forward => "Mouse5",
        _ => "MouseUnknown",
    }
}

/// Vanilla `Minecraft.handleKeybinds`'s device-agnostic half: the
/// [`WindowInputEvent`] one resolved gameplay input emits.
///
/// Priority order matters only for a conflicting binding (one input bound to
/// two actions); vanilla consumes both, so this order is the tie-break and is
/// documented here rather than repeated at each call site.
///
/// The surfaces the host window implements itself — the chat bar
/// (`key.chat` / `key.command`), the camera controller
/// (`key.togglePerspective`) and the inventory sorter (`key.sort_inventory`) —
/// are dispatched by [`GpuApp::apply_bound_gameplay`] straight from the
/// player's configured `[keys]` slots, so they are not events this pure router
/// can answer without the settings.
pub(in crate::window) fn bound_input_event(bound: &BoundInputs, ctrl: bool) -> Option<WindowInputEvent> {
    if let Some(slot) = bound.hotbar_slot() {
        return Some(WindowInputEvent::SelectHotbar(slot));
    }
    if bound.has(VanillaAction::Drop) {
        return Some(WindowInputEvent::DropItem { entire_stack: ctrl });
    }
    if bound.has(VanillaAction::SwapOffhand) {
        return Some(WindowInputEvent::SwapOffhand);
    }
    if bound.has(VanillaAction::Inventory) {
        return Some(WindowInputEvent::OpenInventory);
    }
    if bound.has(VanillaAction::Command) {
        return Some(WindowInputEvent::OpenChat {
            slash_prefill: true,
        });
    }
    if bound.has(VanillaAction::Chat) {
        return Some(WindowInputEvent::OpenChat {
            slash_prefill: false,
        });
    }
    if bound.has(VanillaAction::SortInventory) {
        return Some(WindowInputEvent::SortInventory);
    }
    if bound.has(VanillaAction::Advancements) {
        return Some(WindowInputEvent::OpenAdvancements);
    }
    None
}

/// Pure input router shared by the window loop and display-free tests.
#[derive(Clone, Debug, Default)]
pub struct WindowInputRouter {
    pub debug_chords: DebugChordState,
    pub f3_held: bool,
    pub f3_chord_consumed: bool,
    pub tab_list_held: bool,
}

impl WindowInputRouter {
    /// Process a physical key transition. `ctrl` is the current modifier state.
    pub fn route_key(
        &mut self,
        key: KeyCode,
        state: ElementState,
        ctrl: bool,
    ) -> Vec<WindowInputEvent> {
        self.route_key_with_context(key, state, ctrl, None, None, false)
    }

    /// Supply authoritative player/target data when available for F3+C/I/N/F4.
    ///
    /// Display-free callers have no live settings, so the input resolves
    /// against the shipped defaults — the same one owner
    /// ([`ClientSettings::default`]) the window dispatches from.
    pub fn route_key_with_context(
        &mut self,
        key: KeyCode,
        state: ElementState,
        ctrl: bool,
        player: Option<PlayerDebugInfo<'_>>,
        target: Option<DebugTarget<'_>>,
        has_permission_level_2: bool,
    ) -> Vec<WindowInputEvent> {
        let bound =
            BoundInputs::resolve_interactive(default_client_settings(), &format!("{key:?}"));
        self.route_bound_inputs(
            Some(key),
            &bound,
            state,
            ctrl,
            player,
            target,
            has_permission_level_2,
        )
    }

    /// Route one already-resolved input. `physical` is only consulted for the
    /// F3 debug chords, which vanilla binds to raw keys rather than to
    /// `KeyMapping`s — a mouse button passes `None`.
    #[allow(clippy::too_many_arguments)]
    pub fn route_bound_inputs(
        &mut self,
        physical: Option<KeyCode>,
        bound: &BoundInputs,
        state: ElementState,
        ctrl: bool,
        player: Option<PlayerDebugInfo<'_>>,
        target: Option<DebugTarget<'_>>,
        has_permission_level_2: bool,
    ) -> Vec<WindowInputEvent> {
        self.route_bound_inputs_localized(
            physical,
            bound,
            state,
            ctrl,
            player,
            target,
            has_permission_level_2,
            None,
        )
    }

    /// [`Self::route_bound_inputs`] with an optional Vanilla lang-key
    /// translator so F3 debug chord chat messages use the active locale.
    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    pub fn route_bound_inputs_localized(
        &mut self,
        physical: Option<KeyCode>,
        bound: &BoundInputs,
        state: ElementState,
        ctrl: bool,
        player: Option<PlayerDebugInfo<'_>>,
        target: Option<DebugTarget<'_>>,
        has_permission_level_2: bool,
        localize_key: Option<&dyn Fn(&str, &str) -> String>,
    ) -> Vec<WindowInputEvent> {
        let pressed = state == ElementState::Pressed;
        let Some(key) = physical else {
            return self.route_bound_event(bound, state, ctrl);
        };
        if key == KeyCode::F3 {
            if pressed {
                if !self.f3_held {
                    self.f3_chord_consumed = false;
                }
                self.f3_held = true;
                return Vec::new();
            }
            if !self.f3_held {
                return Vec::new();
            }
            self.f3_held = false;
            let consumed = std::mem::take(&mut self.f3_chord_consumed);
            let mut events = Vec::new();
            if let Some(mode) = player.map(|info| info.gamemode) {
                if let Some(action) = finish_gamemode_switcher(&mut self.debug_chords, mode) {
                    events.push(WindowInputEvent::DebugChord(action));
                }
            } else {
                self.debug_chords.gamemode_switcher = None;
            }
            if !consumed {
                self.debug_chords.toggle_debug_overlay();
                events.push(WindowInputEvent::SetDebugOverlayVisible(
                    self.debug_chords.show_debug_overlay,
                ));
            }
            return events;
        }

        if self.f3_held && pressed {
            if let Some(chord) = f3_chord_for_key(key) {
                self.f3_chord_consumed = true;
                let mut context = DebugChordContext::new(&mut self.debug_chords);
                context.player = player;
                context.target = target;
                context.has_permission_level_2 = has_permission_level_2;
                context.localize_key = localize_key;
                let action = handle_f3_chord(chord, &mut context);
                return vec![WindowInputEvent::DebugChord(action)];
            }
        }

        self.route_bound_event(bound, state, ctrl)
    }

    /// The device-agnostic half of vanilla `Minecraft.handleKeybinds`: every
    /// action the resolved input fires, as [`WindowInputEvent`]s.
    ///
    /// Shared by the keyboard path (`route_bound_inputs`) and the grabbed-mouse
    /// path, so a mouse button rebound to `key.drop`, `key.hotbar.3` or
    /// `key.inventory` behaves exactly like the keyboard binding it replaced.
    pub fn route_bound_event(
        &mut self,
        bound: &BoundInputs,
        state: ElementState,
        ctrl: bool,
    ) -> Vec<WindowInputEvent> {
        let pressed = state == ElementState::Pressed;
        if bound.has(VanillaAction::PlayerList) {
            if self.tab_list_held != pressed {
                self.tab_list_held = pressed;
                return vec![WindowInputEvent::SetTabListVisible(pressed)];
            }
            return Vec::new();
        }
        if !pressed {
            return Vec::new();
        }
        let Some(event) = bound_input_event(bound, ctrl) else {
            return Vec::new();
        };
        vec![event]
    }

    /// A lost focus must not leave F3 or Tab logically held.
    pub fn release_held_keys(&mut self) -> Option<WindowInputEvent> {
        self.f3_held = false;
        self.f3_chord_consumed = false;
        self.debug_chords.gamemode_switcher = None;
        let tab_was_held = std::mem::take(&mut self.tab_list_held);
        tab_was_held.then_some(WindowInputEvent::SetTabListVisible(false))
    }
}

pub(in crate::window) fn f3_chord_for_key(key: KeyCode) -> Option<F3Chord> {
    Some(match key {
        KeyCode::KeyA => F3Chord::A,
        KeyCode::KeyB => F3Chord::B,
        KeyCode::KeyC => F3Chord::C,
        KeyCode::KeyD => F3Chord::D,
        KeyCode::F4 => F3Chord::F4,
        KeyCode::KeyG => F3Chord::G,
        KeyCode::KeyH => F3Chord::H,
        KeyCode::KeyI => F3Chord::I,
        KeyCode::KeyN => F3Chord::N,
        KeyCode::KeyP => F3Chord::P,
        KeyCode::KeyQ => F3Chord::Q,
        KeyCode::KeyT => F3Chord::T,
        KeyCode::Digit1 => F3Chord::Key1,
        KeyCode::Digit2 => F3Chord::Key2,
        KeyCode::Digit3 => F3Chord::Key3,
        _ => return None,
    })
}

/// Key set for FPS movement.
#[derive(Default)]
pub(in crate::window) struct Keys {
    pub(in crate::window) forward: bool,
    pub(in crate::window) back: bool,
    pub(in crate::window) left: bool,
    pub(in crate::window) right: bool,
    pub(in crate::window) up: bool,
    pub(in crate::window) down: bool,
    pub(in crate::window) sprint: bool,
}

impl Keys {
    pub(in crate::window) fn move_input(&self) -> MoveInput {
        let axis = |pos: bool, neg: bool| match (pos, neg) {
            (true, false) => 1.0,
            (false, true) => -1.0,
            _ => 0.0,
        };
        MoveInput {
            forward: axis(self.forward, self.back),
            strafe: axis(self.right, self.left),
            vertical: axis(self.up, self.down),
            sprint: self.sprint,
        }
    }
}

pub(in crate::window) fn toggle_fullscreen_setting(settings: &mut UiSettings) {
    settings.fullscreen = !settings.fullscreen;
}

pub(in crate::window) fn mouse_pitch_delta(delta_y: f64, invert_y: bool) -> f64 {
    if invert_y {
        -delta_y
    } else {
        delta_y
    }
}

pub(in crate::window) fn ui_key(code: KeyCode) -> Option<UiKey> {
    Some(match code {
        KeyCode::Tab => UiKey::Tab,
        KeyCode::ArrowUp => UiKey::Up,
        KeyCode::ArrowDown => UiKey::Down,
        KeyCode::ArrowLeft => UiKey::Left,
        KeyCode::ArrowRight => UiKey::Right,
        KeyCode::Enter => UiKey::Enter,
        KeyCode::Backspace => UiKey::Backspace,
        _ => return None,
    })
}

/// Physical pixels a touchpad reports for one wheel line at 100 % display
/// scaling.
///
/// The line normalization, `mouseWheelSensitivity` and the menu scroll slots
/// are all authored in logical pixels, so a raw winit `PixelDelta` (typed as a
/// `PhysicalPosition`) is divided by this constant times the window's scale
/// factor before it reaches them.
pub(in crate::window) const PIXELS_PER_SCROLL_LINE: f64 = 40.0;

/// Normalize a touchpad's physical `PixelDelta` into wheel lines.
///
/// Winit reports scroll in physical pixels; without dividing by the display
/// scale factor the same physical gesture scrolls 1.5×/2× as far at 150 %/200 %
/// display scaling, so a HiDPI desktop had a faster wheel than a 100 % one.
pub(in crate::window) fn scroll_pixels_to_lines(pixels: f64, scale_factor: f64) -> f64 {
    let scale = if scale_factor.is_finite() {
        scale_factor.clamp(0.5, 4.0)
    } else {
        1.0
    };
    pixels / (PIXELS_PER_SCROLL_LINE * scale)
}

/// Physical touchpad pixels → GUI units, the space the menu scroll slots and
/// `keyboard_edge_scroll`'s row pitch use.
pub(in crate::window) fn scroll_pixels_to_gui(pixels: f64, gui_scale: u32) -> f32 {
    if !pixels.is_finite() {
        return 0.0;
    }
    (pixels / f64::from(gui_scale.max(1))) as f32
}

/// Convert a raw vertical wheel/trackpad scroll delta into discrete integer
/// steps honoring vanilla's `mouseWheelSensitivity` (`0.01..=10.0`) and
/// `discreteMouseScroll` (snapping fractional deltas to `±1` before scaling).
pub(in crate::window) fn resolve_scroll_steps(
    accum: &mut f32,
    delta_y: f64,
    sensitivity: f64,
    discrete: bool,
) -> i32 {
    if !delta_y.is_finite() || delta_y == 0.0 {
        return 0;
    }
    let sens = if sensitivity.is_finite() {
        sensitivity.clamp(0.01, 10.0)
    } else {
        1.0
    };
    let raw = if discrete { delta_y.signum() } else { delta_y };
    let scaled = (raw * sens) as f32;
    if !scaled.is_finite() || scaled == 0.0 {
        return 0;
    }
    if *accum != 0.0 && scaled.signum() != accum.signum() {
        *accum = 0.0;
    }
    *accum += scaled;
    let steps = accum.trunc() as i32;
    if steps != 0 {
        *accum -= steps as f32;
    }
    steps
}

impl GpuApp {
    /// Mirror of the `ModifiersChanged` event's state write — headless
    /// tests drive `Ctrl`/`Cmd` chords through the same field the real
    /// event path sets.
    pub fn set_modifiers(&mut self, state: ModifiersState) {
        self.modifiers = state;
    }

    /// Single authority for the selected hotbar slot: the live session's HUD
    /// when attached, otherwise the UI HUD copy.
    pub(in crate::window) fn selected_hotbar_slot(&self) -> usize {
        self.live
            .as_ref()
            .map_or(self.ui.hud.selected_slot, |live| live.hud.selected_slot)
            .min(8)
    }

    /// Vanilla `MouseHandler.onScroll` in-world wheel dispatch: adjusts
    /// spectator flying speed while spectating, otherwise cycles the
    /// authoritative hotbar slot (`Inventory.swapPaint`) without consulting
    /// stale router shadows.
    pub(in crate::window) fn scroll_hotbar(&mut self, steps: i32) {
        if steps == 0 {
            return;
        }
        if let Some(live) = &mut self.live {
            if live.is_spectator() {
                let speed =
                    (live.player_abilities.flying_speed + steps as f32 * 0.005).clamp(0.0, 0.2);
                live.player_abilities.flying_speed = speed;
                return;
            }
            let current = i32::from(live.hud.selected_slot.min(8) as u8);
            let next = (current - steps).rem_euclid(9) as u8;
            self.apply_window_input(WindowInputEvent::SelectHotbar(next));
        }
    }

    /// Drive one [`WindowInputEvent`] through the same handler `handle_key`
    /// uses — the display-free way tests exercise the keybind path.
    pub fn dispatch_input(&mut self, event: WindowInputEvent) {
        self.apply_window_input(event);
    }

    /// Central ownership check for overlays that suspend world input.
    ///
    /// The screen half is [`Self::active_gameplay_screen`] — the single owner of
    /// "which screen is up" — and the remaining arms are the surfaces that are
    /// not [`Screen`]s but still own the keyboard: the chat bar, the sign
    /// editor, the claims map and the bed-sleep overlay.
    pub(in crate::window) fn has_gameplay_modal(&self) -> bool {
        self.active_gameplay_screen() != crate::window::screens::ActiveGameplayScreen::Hud
            || self.paused
            || self.chat_bar.is_some()
            || self.ui.sign_editor.is_some()
            || self.ui.claims_ui.is_some()
            || self.live_is_sleeping()
    }

    pub(in crate::window) fn clear_gameplay_controls(&mut self) {
        // The sneak *state* or the held key: toggle-crouch and server/session
        // sneak truth can hold the pose with `keys.down` already false, so the
        // raw key alone would miss the stop-sneak edge.
        let stop_sneak = self
            .live
            .as_ref()
            .is_some_and(|live| live.sneaking)
            || self.keys.down;
        // The sprint *state*, not the key: a double-tap sprint runs with the
        // sprint key released, so `keys.sprint` alone would miss the stop.
        let stop_sprint = self.live.as_ref().is_some_and(|live| live.sprinting);
        self.keys = Keys::default();
        self.left_mouse_held = false;
        self.right_mouse_held = false;
        // The push-to-talk key is a held gameplay input like the movement
        // keys: a screen that takes the keyboard drops the hold, so the
        // microphone gate closes instead of staying open behind a menu.
        self.voice_ptt_held = false;
        if let Some(live) = &mut self.live {
            live.cancel_mining();
            live.release_item_use();
            if stop_sneak {
                live.player_command(1);
            }
            if stop_sprint {
                live.player_command(4);
            }
        }
    }

    /// `true` when `input` is the binding for one of the Megu `KeyMapping`s —
    /// claims and the two voice keys — resolved from the same `extra_keybinds`
    /// map the Controls screen writes and compared on the same canonical name.
    fn megu_keybind_matches(&self, keybind: &str, default_binding: &str, input: &str) -> bool {
        let binding = self
            .ui
            .settings
            .extra_keybinds
            .get(keybind)
            .map(String::as_str)
            .unwrap_or(default_binding);
        !binding.is_empty() && normalize_input_name(binding) == normalize_input_name(input)
    }

    /// True when key/mouse input belongs to the UI layer (pause menus and
    /// every non-HUD screen) rather than gameplay movement.
    pub(in crate::window) fn ui_wants_input(&self) -> bool {
        self.paused || self.ui.screen != Screen::InGameHud
    }

    /// Forward device wheel motion to the scrollable menu screens owned by
    /// `UiState`. Winit's positive vertical delta moves content down (the
    /// scroll-up gesture), while `UiState::scroll_menu` positive values move
    /// the menu downward, so the sign flips at this host boundary. Line
    /// deltas use vanilla's 24px row pitch; pixel deltas keep their native
    /// resolution.
    pub(in crate::window) fn scroll_menu_from_wheel(&mut self, delta: winit::event::MouseScrollDelta) -> bool {
        // The scroll slots and the keyboard step are both GUI units, so a
        // touchpad's physical `PixelDelta` is divided by this frame's GUI
        // scale — raw framebuffer pixels scrolled `gui_scale` times too far on
        // every window taller than vanilla's 240 GUI lines.
        let gui_scale = self
            .active
            .as_ref()
            .map_or(1, |active| self.ui.effective_scale(active.size.height.max(1)));
        let menu_pixels = match delta {
            winit::event::MouseScrollDelta::LineDelta(_, y) => -y * 24.0,
            winit::event::MouseScrollDelta::PixelDelta(pos) => {
                -scroll_pixels_to_gui(pos.y, gui_scale)
            }
        };
        let scroll_px = menu_pixels.round() as i32;
        if scroll_px == 0
            || !matches!(
                self.ui.screen,
                Screen::Settings(_)
                    | Screen::Singleplayer
                    | Screen::CreateWorld
                    | Screen::Friends
            )
        {
            return false;
        }
        self.ui.scroll_menu(scroll_px);
        true
    }

    /// Report client status outside the server chat stream.
    /// Install the hook that discovers the mod `KeyMapping`s, and register
    /// whatever it finds right away.
    pub fn set_mod_keybind_provider(&mut self, provider: ModKeybindProvider) {
        self.mod_keybind_provider = Some(provider);
        self.register_loaded_mod_keybinds();
    }

    /// Register the mod `KeyMapping`s the installed mod JARs declare.
    ///
    /// Registration is what makes a mod binding real: the row joins the
    /// Controls → Key Binds list under the mod's own category, the player's
    /// value (or the mod's declared default) joins the binding model, and the
    /// input seam then dispatches it like any vanilla action. Re-registering
    /// after a mod reload is idempotent and keeps the player's binding.
    pub fn register_loaded_mod_keybinds(&mut self) -> usize {
        let Some(provider) = self.mod_keybind_provider else {
            return 0;
        };
        let jars = title_mod_jars(&self.session_paths);
        if jars.is_empty() {
            return 0;
        }
        let descriptors = provider(&jars);
        let registered = descriptors.len();
        register_mod_keybind_defaults(&mut self.ui.settings, &descriptors);
        self.ui.register_mod_keybinds(&descriptors);
        self.ui.sync_keybind_rows();
        registered
    }

    /// Bound mod keybind presses awaiting the mod bridge, in press order.
    pub fn mod_keybind_presses(&self) -> &[ModKeybindPress] {
        &self.mod_keybind_presses
    }

    /// Take the queued mod keybind presses for the mod bridge.
    pub fn take_mod_keybind_presses(&mut self) -> Vec<ModKeybindPress> {
        std::mem::take(&mut self.mod_keybind_presses)
    }

    /// Route a press/release to the open container screen when one is up.
    /// Returns `true` when the event was consumed by the screen.
    /// Grabbed in-game world clicks — vanilla `startAttack`/`startUseItem`
    /// crosshair dispatch: an entity hit wins only when nearer than the
    /// traced block, then dig/interact falls back to block/air.
    pub(in crate::window) fn world_mouse_input(&mut self, state: ElementState, button: MouseButton) {
        if self.has_gameplay_modal() {
            return;
        }
        // Resolve the button through the same canonical `InputBinding` path the
        // keyboard uses. `key.attack`/`key.use`/`key.pickItem` (and every other
        // gameplay action a player may put on `Mouse4`/`Mouse5`) become the
        // device-independent answer; the physical button only names the input.
        let bound = self.bound_mouse_inputs(button);
        let pressed = state == ElementState::Pressed;
        if bound.has(VanillaAction::UseItem)
            && pressed
            && self
                .live
                .as_ref()
                .is_some_and(|live| live.crosshair_pick().is_none())
            && self.open_held_writable_book()
        {
            return;
        }
        let input_name = mouse_button_input_name(button);
        // Device-agnostic actions (`key.hotbar.*`, `key.drop`,
        // `key.swapOffhand`, `key.inventory`, `key.chat`, ...): vanilla reads
        // these from `KeyMapping` click counts, which carry no device, so a
        // mouse button bound to one behaves exactly like the key.
        let ctrl_held = control_held(self.gui_modifiers, self.modifiers);
        for event in self
            .input_router
            .route_bound_event(&bound, state, ctrl_held)
        {
            self.apply_window_input(event);
        }
        self.apply_bound_gameplay(input_name, &bound, pressed);
        let attack = bound.has(VanillaAction::Attack);
        let use_item = bound.has(VanillaAction::UseItem);
        let pick_block = bound.has(VanillaAction::PickBlock);
        if !attack && !use_item && !pick_block {
            return;
        }
        let warn_percent = self.ui.settings.qol.tool_warn_percent;
        let prevent_tool_break = self.ui.settings.qol.prevent_tool_break;
        if self.live.as_ref().is_some_and(LiveSession::is_dead) {
            return;
        }
        // Each branch re-borrows the session on its own: the use-item press
        // hands control to `start_use_item`, which takes `&mut self`, so a
        // session borrow held across it would not compile — and holding one
        // would mean an action reaching into another action's state.
        if attack {
            if pressed {
                // Vanilla `Minecraft.startAttack` gates the click on
                // `!player.isSpectator()` — spectator (wire id 3) neither
                // attacks nor breaks, while adventure (2) does both: the
                // `CanDestroy` block predicate is `Player
                // .blockActionRestricted`, which the server evaluates on the
                // `player_action` this dispatch sends. The gate is scoped to
                // this press, so a spectator's right-click and pick still reach
                // the server (its container peek happens before
                // `skip_block_use`).
                self.start_attack(warn_percent, prevent_tool_break);
            } else if let Some(live) = &mut self.live {
                live.cancel_mining();
            }
        }
        if use_item {
            if pressed {
                // Vanilla `Minecraft.startUseItem` arms the held-repeat gate
                // (`rightClickDelay = 4`) after the interaction runs.
                self.right_click_delay.on_start_use();
                self.use_repeat_accum = 0.0;
                self.start_use_item();
            } else {
                self.use_repeat_accum = 0.0;
                if let Some(live) = &mut self.live {
                    live.release_item_use();
                }
            }
        }
        if pick_block && pressed {
            let control = control_held(self.gui_modifiers, self.modifiers);
            self.pick_block(control);
        }
    }

    /// Vanilla `Minecraft.startAttack`: the left-click press, for the mode that
    /// is allowed to have one.
    ///
    /// Survival, creative and adventure all reach this; spectator does not
    /// (`Player.isSpectator` is the only bar — adventurers may hit entities and
    /// may start a dig the server will allow through the held item's
    /// `CanDestroy` predicate).
    fn start_attack(&mut self, warn_percent: u8, prevent_tool_break: bool) {
        if self.miss_time > 0 {
            return;
        }
        let Some(live) = &mut self.live else { return };
        if !live.can_attack() {
            return;
        }
        match live.crosshair_pick() {
            Some(CrosshairPick::Entity(hit)) => {
                live.attack_entity(hit.entity_id);
            }
            Some(CrosshairPick::Block(hit)) => {
                if let Some((damage, max_damage)) = held_tool_durability(live, LiveSession::MAIN_HAND)
                {
                    match check_tool_durability_warning(
                        damage,
                        max_damage,
                        warn_percent,
                        prevent_tool_break,
                    ) {
                        ToolDurability::BlockLastUse => {
                            live.hud.actionbar = "Tool protected from breaking".to_owned();
                            live.hud_revision += 1;
                            return;
                        }
                        ToolDurability::LowWarning { remaining } => {
                            live.hud.actionbar = format!("Tool durability low ({remaining})");
                            live.hud_revision += 1;
                        }
                        ToolDurability::Ok => {}
                    }
                }
                live.begin_mining(hit.block_pos, hit.face as i8);
            }
            None => {
                // `Minecraft.startAttack` MISS: creative has no miss time,
                // but every game mode resets the attack-strength ticker.
                if live.game_mode != crate::live_session::GAME_MODE_CREATIVE {
                    self.miss_time = 10;
                }
                live.reset_attack_strength_ticker();
            }
        }
        live.swing(LiveSession::MAIN_HAND);
    }

    /// Vanilla `Minecraft.pickBlock`: clone the hovered block or entity's item
    /// into the player's hand.
    ///
    /// `control` is `Screen.hasControlDown()`, which vanilla's creative
    /// `pickBlock` reads as "clone the block entity's NBT too"
    /// (`ClientboundBlockEntityDataPacket`-shaped `ServerboundBlockEntityTagQuery`
    /// round trip). The clone item comes from the registries — never from a
    /// table — through `LiveSession`'s `clone_item_for_block` /
    /// `clone_item_for_entity`.
    fn pick_block(&mut self, control: bool) {
        let Some(live) = &mut self.live else {
            return;
        };
        let previous_item = live
            .item_in_hand(LiveSession::MAIN_HAND)
            .map(str::to_owned);
        let picked = match live.crosshair_pick() {
            Some(CrosshairPick::Block(hit)) => {
                let block_name = live
                    .looking_at_block
                    .as_ref()
                    .filter(|(pos, _)| *pos == hit.block_pos)
                    .map(|(_, name)| name.clone())
                    .unwrap_or_default();
                if block_name.is_empty() {
                    return;
                }
                let Some(item_id) = crate::live_session::clone_item_for_block(
                    protocol_767_table(),
                    &block_name,
                ) else {
                    // Vanilla picks air for a block with no item (`water`,
                    // `lava`, `fire`) and adds nothing to the inventory.
                    return;
                };
                // Control-pick in creative also clones the block entity's NBT.
                if control && live.game_mode == crate::live_session::GAME_MODE_CREATIVE {
                    live.query_block_entity_tag(hit.block_pos);
                }
                live.pick_item(item_id)
            }
            Some(CrosshairPick::Entity(hit)) => {
                // Vanilla `Minecraft.pickBlock`: entity pick is creative-only.
                if live.game_mode != crate::live_session::GAME_MODE_CREATIVE {
                    return;
                }
                let Some(entity_type) = live
                    .world
                    .entities
                    .get(&hit.entity_id)
                    .map(|entity| entity.entity_type)
                else {
                    return;
                };
                let Some(entity_name) = entity_type_registry_name(entity_type) else {
                    return;
                };
                let Some(item_id) = crate::live_session::clone_item_for_entity(
                    protocol_767_table(),
                    entity_name,
                ) else {
                    return;
                };
                live.pick_item(item_id)
            }
            None => false,
        };
        if picked {
            if megu_core::combat::should_reset_attack_ticker(
                previous_item.as_deref(),
                live.item_in_hand(LiveSession::MAIN_HAND),
            ) {
                live.reset_attack_strength_ticker();
            }
            live.sync_hud_to(&mut self.ui.hud);
        }
    }

    /// Vanilla `Minecraft.startUseItem`: resolve one hand with the
    /// `[MAIN_HAND, OFF_HAND]` fallback and carry it through the target
    /// interaction, the held-item use, and the arm swing. The press edge and
    /// the `rightClickDelay` held repeat share this dispatch, so a held
    /// right-click keeps placing/interacting every four ticks.
    fn start_use_item(&mut self) {
        let warn_percent = self.ui.settings.qol.tool_warn_percent;
        let prevent_tool_break = self.ui.settings.qol.prevent_tool_break;
        let Some(live) = &mut self.live else { return };
        if live.is_dead() {
            return;
        }
        let hand = live.use_hand();
        match live.crosshair_pick() {
            Some(CrosshairPick::Entity(hit)) => {
                let entity_origin = live
                    .world
                    .entities
                    .get(&hit.entity_id)
                    .map(|entity| entity.pos)
                    .unwrap_or([0.0; 3]);
                let at = Some([
                    (hit.hit_pos[0] - entity_origin[0]) as f32,
                    (hit.hit_pos[1] - entity_origin[1]) as f32,
                    (hit.hit_pos[2] - entity_origin[2]) as f32,
                ]);
                // `interact_at` then plain `interact`, both on the
                // resolved hand.
                live.interact_entity(hit.entity_id, at, hand);
                live.interact_entity(hit.entity_id, None, hand);
                live.swing(hand);
            }
            Some(CrosshairPick::Block(hit)) => {
                if let Some((damage, max_damage)) = held_tool_durability(live, hand) {
                    match check_tool_durability_warning(
                        damage,
                        max_damage,
                        warn_percent,
                        prevent_tool_break,
                    ) {
                        ToolDurability::BlockLastUse => {
                            live.hud.actionbar = "Tool protected from breaking".to_owned();
                            live.hud_revision += 1;
                            return;
                        }
                        ToolDurability::LowWarning { remaining } => {
                            live.hud.actionbar = format!("Tool durability low ({remaining})");
                            live.hud_revision += 1;
                        }
                        ToolDurability::Ok => {}
                    }
                }
                // The packet always rides the wire: the server owns the
                // arm of `performUseItemOn`, and its Spectator container
                // peek is checked before `skip_block_use`. `use_item_on`
                // drops only the block-interaction prediction while
                // `skip_block_use` holds.
                live.use_item_on(
                    hand,
                    hit.block_pos,
                    i32::from(hit.face as u8),
                    hit.cursor_in_block,
                    hit.inside,
                );
                // Vanilla opens client-side editor screens directly when right-clicking
                // operator technical blocks (Command/Structure/Jigsaw) without sneaking.
                let tech_block = if !self.keys.down {
                    let raw_name = live.block_name_at(hit.block_pos);
                    let base_name = raw_name
                        .split('[')
                        .next()
                        .unwrap_or(raw_name.as_str())
                        .strip_prefix("minecraft:")
                        .unwrap_or(raw_name.as_str());
                    match base_name {
                        "command_block" => Some(0u8),
                        "repeating_command_block" => Some(1u8),
                        "chain_command_block" => Some(2u8),
                        "structure_block" => Some(3u8),
                        "jigsaw" => Some(4u8),
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(kind) = tech_block {
                    self.close_all_gameplay_modals();
                    match kind {
                        0..=2 => {
                            let mut state = megu_ui::state::CommandBlockState::default();
                            state.block_pos = hit.block_pos;
                            state.mode = match kind {
                                1 => megu_ui::state::CommandBlockMode::Repeat,
                                2 => megu_ui::state::CommandBlockMode::Chain,
                                _ => megu_ui::state::CommandBlockMode::Impulse,
                            };
                            self.ui.open_command_block(state);
                            debug_assert_eq!(self.ui.screen, Screen::CommandBlock);
                        }
                        3 => {
                            let mut state = megu_ui::state::StructureBlockState::default();
                            state.block_pos = hit.block_pos;
                            self.ui.open_structure_block(state);
                            debug_assert_eq!(self.ui.screen, Screen::StructureBlock);
                        }
                        _ => {
                            let mut state = megu_ui::state::JigsawBlockState::default();
                            state.block_pos = hit.block_pos;
                            self.ui.open_jigsaw_block(state);
                            debug_assert_eq!(self.ui.screen, Screen::JigsawBlock);
                        }
                    }
                    self.set_cursor_grab(false);
                } else {
                    // Starts (and swings) the held-item use for this hand.
                    live.begin_item_use(hand, true);
                }
            }
            None => {
                live.begin_item_use(hand, false);
                live.swing(hand);
            }
        }
    }

    /// Vanilla `Minecraft.tick`: while the use button stays held and the
    /// `rightClickDelay` gate has run out, `startUseItem` runs again — four
    /// game ticks after the press edge and every four ticks after that.
    pub(in crate::window) fn advance_held_use_repeat(&mut self, dt: f32, gameplay_active: bool) {
        self.use_repeat_accum += dt.clamp(0.0, 0.25);
        let mut repeat = false;
        let mut steps = 0;
        while self.use_repeat_accum >= GAME_TICK_SECS && steps < RIGHT_CLICK_DELAY_TICKS {
            self.use_repeat_accum -= GAME_TICK_SECS;
            steps += 1;
            // Both counters advance on the 20 Hz clock every tick — even while
            // a continuous use item is active — like `Minecraft.tick`.
            self.miss_time = self.miss_time.saturating_sub(1);
            let ready = self.right_click_delay.tick();
            if ready
                && gameplay_active
                && self.right_mouse_held
                && !self
                    .live
                    .as_ref()
                    .is_some_and(LiveSession::is_using_continuous_item)
            {
                self.right_click_delay.on_start_use();
                repeat = true;
            }
        }
        if repeat {
            self.start_use_item();
        }
    }

    /// Vanilla `Screen.hasShiftDown()` for this frame's modifier state.
    pub(in crate::window) fn shift_held(&self) -> bool {
        shift_held(self.gui_modifiers, self.modifiers)
    }

    pub(in crate::window) fn update_gui_key(&mut self, code: KeyCode, state: ElementState) {
        let mask = match code {
            KeyCode::ShiftLeft => 1,
            KeyCode::ShiftRight => 2,
            KeyCode::ControlLeft => 4,
            KeyCode::ControlRight => 8,
            _ => 0,
        };
        if state == ElementState::Pressed {
            self.gui_modifiers |= mask;
        } else {
            self.gui_modifiers &= !mask;
        }
    }

    /// The same resolution for a mouse button, on the canonical
    /// `InputBinding` names the capture path stores, so `Mouse4` bound to
    /// `key.attack` attacks exactly like `MouseLeft` bound to it.
    pub(in crate::window) fn bound_mouse_inputs(&self, button: MouseButton) -> BoundInputs {
        BoundInputs::resolve_interactive(&self.persisted_settings, mouse_button_input_name(button))
    }

    /// Held-state and edge-triggered gameplay actions of one resolved input.
    ///
    /// Vanilla `Minecraft.handleKeybinds` order. A resolved input may fire
    /// several actions when the player created a conflict; every one of them
    /// runs here, because vanilla reports the conflict in the Controls screen
    /// instead of silently dropping a binding.
    fn claims_keybind_matches(&self, input: &str) -> bool {
        self.megu_keybind_matches(
            KEYBIND_MEGU_CLAIMS,
            megu_ui::state::KEYBIND_MEGU_CLAIMS_DEFAULT,
            input,
        )
    }

    pub(in crate::window) fn apply_bound_gameplay(&mut self, input: &str, bound: &BoundInputs, pressed: bool) {
        if bound.is_empty() {
            return;
        }
        if bound.has(VanillaAction::Forward) {
            self.keys.forward = pressed;
        }
        if bound.has(VanillaAction::Back) {
            self.keys.back = pressed;
        }
        if bound.has(VanillaAction::Left) {
            self.keys.left = pressed;
        }
        if bound.has(VanillaAction::Right) {
            self.keys.right = pressed;
        }
        if bound.has(VanillaAction::Jump) {
            self.keys.up = pressed;
            if pressed && !self.paused {
                if let Some(live) = &mut self.live {
                    // Vanilla creative double-jump: a second jump press inside
                    // ~7 ticks toggles flight instead of re-jumping/elytra.
                    // `toggle_flight` no-ops without the server's `may_fly`
                    // grant, so normal jump behavior is preserved outside
                    // creative.
                    let double_tap = self
                        .last_space_press
                        .is_some_and(|t| t.elapsed() <= Duration::from_millis(350));
                    self.last_space_press = Some(Instant::now());
                    if !(double_tap && live.toggle_flight()) {
                        live.try_start_elytra();
                    }
                }
            }
        }
        if bound.has(VanillaAction::Sneak) {
            // Sneak transitions ride `player_command` (0 start / 1 stop) —
            // emitted once per edge, not per frame. `Options.toggleCrouch`
            // switches the edge source from the key state to the latch, so a
            // press flips and the release is ignored.
            let next = latched_key_state(
                self.keys.down,
                pressed,
                self.ui.settings.vanilla.toggle_crouch,
            );
            if next != self.keys.down {
                self.keys.down = next;
                if !self.paused {
                    if let Some(live) = &mut self.live {
                        live.player_command(if next { 0 } else { 1 });
                    }
                }
            }
        }
        if bound.has(VanillaAction::Sprint) {
            // `Options.keySprint` state only: `keys.sprint` is the "sprint
            // key held" input `LiveSession::update_sprinting` reads each
            // physics step. The `isSprinting` state machine — not this key
            // edge — owns the START/STOP_SPRINTING `player_command` wire
            // flag, so no packet is emitted here.
            self.keys.sprint = latched_key_state(
                self.keys.sprint,
                pressed,
                self.ui.settings.vanilla.toggle_sprint,
            );
        }
        if bound.has(VanillaAction::Zoom) {
            self.camera_controller.set_zoomed(pressed && !self.paused);
        }
        if pressed && !self.paused && bound.has(VanillaAction::Screenshot) {
            self.screenshot_pending = true;
        }
        if pressed && bound.has(VanillaAction::Fullscreen) {
            toggle_fullscreen_setting(&mut self.ui.settings);
            self.dispatch_ui_action(&UiAction::SettingsChanged);
        }
        if pressed
            && !self.paused
            && configured_key_fires(&self.persisted_settings, VanillaAction::CameraToggle, input)
        {
            self.camera_controller.cycle_mode();
        }
        if pressed {
            for (translation_key, mod_id) in bound.mod_actions() {
                self.record_mod_keybind_press(ModKeybindPress {
                    mod_id: mod_id.to_owned(),
                    translation_key: translation_key.to_owned(),
                    input: input.to_owned(),
                });
            }
        }
    }

    /// Forward one bound mod `KeyMapping` press.
    ///
    /// The press joins [`Self::mod_keybind_presses`] — the queue a mod bridge
    /// drains — and the F3 debug log, so a mod binding that fires is observable
    /// instead of silent. Presentation belongs to the mod: vanilla's mod
    /// `KeyMapping` consumers react to `consumeClick()` themselves, so this
    /// host never invents a status message for one.
    fn record_mod_keybind_press(&mut self, press: ModKeybindPress) {
        self.debug_messages.push(format!(
            "mod keybind: {} ({}) on {}",
            press.translation_key, press.mod_id, press.input
        ));
        if self.debug_messages.len() > 100 {
            let excess = self.debug_messages.len() - 100;
            self.debug_messages.drain(..excess);
        }
        self.mod_keybind_presses.push(press);
        if self.mod_keybind_presses.len() > MOD_KEYBIND_PRESS_LIMIT {
            let excess = self.mod_keybind_presses.len() - MOD_KEYBIND_PRESS_LIMIT;
            self.mod_keybind_presses.drain(..excess);
        }
    }

    pub(in crate::window) fn handle_key(&mut self, code: KeyCode, state: ElementState, event_loop: &ActiveEventLoop) {
        let pressed = state == ElementState::Pressed;
        if pressed && code == KeyCode::Escape && self.ui.screen == Screen::ModSyncPrompt {
            self.dispatch_ui_action(&UiAction::CancelModSync);
            return;
        }
        if self.ui.claims_ui.is_some() {
            if pressed {
                if let Some(key) = ui_key(code) {
                    for action in self.ui.handle_input(UiInputEvent::KeyPressed(key)) {
                        self.dispatch_ui_action(&action);
                    }
                }
            }
            return;
        }
        if self.shader_options_open {
            if !pressed {
                return;
            }
            use megu_ui::shader_screen::ShaderScreenKey as K;
            let key = match code {
                KeyCode::ArrowUp => Some(K::Up),
                KeyCode::ArrowDown => Some(K::Down),
                KeyCode::ArrowLeft => Some(K::Left),
                KeyCode::ArrowRight => Some(K::Right),
                KeyCode::Enter => Some(K::Enter),
                KeyCode::Escape => Some(K::Escape),
                KeyCode::KeyR => Some(K::Reset),
                KeyCode::KeyA => Some(K::Apply),
                _ => None,
            };
            if let Some(key) = key {
                let selection = self.ui.shader_packs.handle_key(key);
                if let Some(selection) = selection {
                    self.apply_shader_screen_selection(selection);
                }
                if code == KeyCode::Escape && self.ui.shader_packs.active_screen().is_none() {
                    self.shader_options_open = false;
                    self.maybe_regrab();
                }
            }
            return;
        }
        if let Some(index) = self.ui.capturing_key_binding {
            if pressed {
                if code == KeyCode::Escape {
                    self.ui.capturing_key_binding = None;
                } else if self.ui.settings.keys.set(index, format!("{code:?}")) {
                    self.ui.capturing_key_binding = None;
                    self.dispatch_ui_action(&UiAction::SettingsChanged);
                }
            }
            return;
        }
        // Controls → Key Binds capture (`KeyBindsList`'s arm/disarm pair):
        // the next physical key is the new binding, and Escape stores `Not
        // Bound` exactly like vanilla — it never restores the previous key.
        // The completion writes the owning settings slot (`[keys]` for the
        // original seventeen, the extra-keybind map for everything else) and
        // `SettingsChanged` re-derives the dispatch model, so the rebind is
        // live on the very next event.
        if let Some(id) = self.ui.capturing_keybind_id.clone() {
            if pressed {
                if code == KeyCode::Escape {
                    self.ui.unbind_key(&id);
                } else {
                    self.ui.rebind_key(&id, &format!("{code:?}"));
                }
                self.dispatch_ui_action(&UiAction::SettingsChanged);
            }
            return;
        }
        if pressed && code == KeyCode::F8 {
            self.save_instant_replay();
            return;
        }
        // OS clipboard/edit chords on text surfaces run before any surface's
        // own key router and before the gameplay path, so `Ctrl`/`Cmd`+`A`/
        // `C`/`X`/`V` reaches the focused field instead of the bound action
        // (`A` is `key.left`, `V` is unbound, ...). This sits above the
        // `book_editor` router and the `text_input_active` swallow below —
        // those two used to return first, which is what made every chord except
        // the chat bar's silently dead.
        if self.clipboard_chord(code, state) {
            self.handle_clipboard_chord(code, event_loop);
            return;
        }
        // Resolve this physical input once, against the live binding model.
        // Every gameplay/inventory branch below tests the resolved action and
        // never the raw key: a key rebound away fires nothing, and an action
        // bound to `Unbound` answers on nothing.
        let input_name = format!("{code:?}");
        let bound = BoundInputs::resolve_interactive(&self.persisted_settings, &input_name);
        if let Some(book) = self.book_editor.as_mut() {
            if pressed {
                use megu_ui::gameplay_screens::BookEditorClick;
                match code {
                    KeyCode::Escape => {
                        let action = book.close();
                        self.dispatch_book_action(action);
                    }
                    KeyCode::ArrowLeft => {
                        book.click(BookEditorClick::Previous);
                    }
                    KeyCode::ArrowRight => {
                        book.click(BookEditorClick::Next);
                    }
                    KeyCode::Backspace => book.backspace(),
                    KeyCode::Enter if book.title_entry => {
                        let action = book.submit_title();
                        self.dispatch_book_action(action);
                    }
                    KeyCode::Enter => book.newline(),
                    _ => {}
                }
            }
            return;
        }
        if pressed && code == KeyCode::Escape && self.credits_screen.is_some() {
            self.escape_end_credits_screen();
            return;
        }
        if pressed && code == KeyCode::Escape && self.creative_inventory.is_some() {
            self.close_creative_inventory();
            return;
        }
        if pressed && code == KeyCode::Escape && self.live_is_sleeping() {
            self.leave_bed();
            return;
        }
        if self.text_input_active()
            && !matches!(
                code,
                KeyCode::Escape
                    | KeyCode::Backspace
                    | KeyCode::Enter
                    | KeyCode::ArrowLeft
                    | KeyCode::ArrowRight
            )
        {
            return;
        }
        // Vanilla `AbstractContainerScreen.keyPressed` tests
        // `options.keyInventory` *first* and closes the screen on it, before
        // any slot hotkey and long before the gameplay-input swallow below —
        // which is why `E` used to do nothing at all while Inventory, a
        // container or the creative catalog was up. The text-surfaces gate
        // above already returned for a focused search/rename field, so a
        // typed `E` still never reaches this.
        if pressed
            && bound.has(VanillaAction::Inventory)
            && !self.container_suspended_for_recipe
            && (self.container_screen.is_some()
                || self.own_inventory_open
                || self.creative_inventory.is_some())
        {
            self.apply_window_input(WindowInputEvent::OpenInventory);
            return;
        }
        if pressed
            && !self.text_input_active()
            && !self
                .container_screen
                .as_ref()
                .is_some_and(|screen| screen.rename_focused)
            && !self.container_suspended_for_recipe
        {
            // Vanilla `AbstractContainerScreen.checkHotbarKeyPressed` matches
            // `Options.keyHotbarSlots` — the same `key.hotbar.*` mappings the
            // world uses — and the slot actions match `key.drop` /
            // `key.swapOffhand`; the raw key never decides. Control is the
            // modifier `hasControlDown()` reads, not the sprint binding.
            let container_hotkey = if let Some(slot) = bound.hotbar_slot() {
                Some(ContainerSlotHotkey::HotbarSwap(slot))
            } else if bound.has(VanillaAction::SwapOffhand) {
                Some(ContainerSlotHotkey::OffhandSwap)
            } else if bound.has(VanillaAction::Drop) {
                Some(if self.gui_modifiers & 12 != 0 {
                    ContainerSlotHotkey::DropStack
                } else {
                    ContainerSlotHotkey::DropOne
                })
            } else {
                None
            };
            if let (Some(key), Some(screen)) = (container_hotkey, self.container_screen.as_mut()) {
                if let Some(action) = screen.handle_slot_hotkey(key) {
                    if let Some(live) = &mut self.live {
                        Self::forward_click_action(live, action);
                    }
                }
                return;
            }
        }
        // Modal text-input Backspace and recipe-overlay hotkeys MUST run BEFORE
        // the `has_gameplay_modal()` swallow below, or Backspace is dead in
        // Creative Search, Anvil Rename, and Recipe Book Search.
        if pressed
            && code == KeyCode::Backspace
            && self
                .container_screen
                .as_ref()
                .is_some_and(|screen| screen.recipe_book_search_focused())
        {
            if let Some(book) = self
                .container_screen
                .as_mut()
                .and_then(ContainerScreenState::recipe_book_mut)
            {
                book.pop_search_char();
            }
            return;
        }
        if pressed
            && code == KeyCode::Backspace
            && self
                .container_screen
                .as_ref()
                .is_some_and(|screen| screen.rename_focused)
        {
            let action = self
                .container_screen
                .as_mut()
                .and_then(ContainerScreenState::handle_rename_backspace);
            if let Some(action) = action {
                self.dispatch_workstation_action(action);
            }
            return;
        }
        if pressed
            && code == KeyCode::Backspace
            && self
                .creative_inventory
                .as_ref()
                .is_some_and(|state| state.tab == megu_ui::creative_screen::CreativeTab::Search)
        {
            if let Some(creative) = &mut self.creative_inventory {
                let mut search = creative.search.clone();
                search.pop();
                creative.set_search(search);
            }
            return;
        }
        if self.handle_overlay_key(code, pressed) {
            return;
        }
        if pressed
            && !self.paused
            && self.ui.settings.qol.recipe_overlay_enabled
            && self.container_screen.is_some()
            && !self.container_suspended_for_recipe
            && matches!(code, KeyCode::KeyR | KeyCode::KeyU | KeyCode::KeyW)
            && self.overlay_focused_item().is_some()
        {
            let focus = match code {
                KeyCode::KeyR => RecipeFocus::Recipes,
                KeyCode::KeyU => RecipeFocus::Uses,
                _ => RecipeFocus::MachineTutorial,
            };
            self.apply_window_input(WindowInputEvent::RecipeBrowserFocus(focus));
            return;
        }
        if self.has_gameplay_modal()
            && self.ui.screen == Screen::InGameHud
            && code != KeyCode::Escape
        {
            return;
        }
        let f3_chord_pressed =
            pressed && self.input_router.f3_held && f3_chord_for_key(code).is_some();
        let player = self.live.as_ref().and_then(|live| {
            let pose = live.pose?;
            let gamemode = match live.game_mode {
                0 => DebugGameMode::Survival,
                1 => DebugGameMode::Creative,
                2 => DebugGameMode::Adventure,
                3 => DebugGameMode::Spectator,
                _ => return None,
            };
            Some(PlayerDebugInfo {
                dimension: &live.world.dimension.name,
                position: pose.feet,
                yaw_deg: f64::from(pose.yaw),
                pitch_deg: f64::from(pose.pitch),
                gamemode,
            })
        });
        // `F3 + I` copies the crosshair target: the traced block's
        // `/setblock` command or the entity's `/summon` command. Entities
        // resolve through the rig registry name; registry gaps keep a
        // deterministic placeholder like the item path does.
        let picked = self.live.as_ref().and_then(LiveSession::crosshair_pick);
        let entity_target_name = match &picked {
            Some(CrosshairPick::Entity(hit)) => self
                .live
                .as_ref()
                .map(|live| debug_entity_target_name(live, hit.entity_id)),
            _ => None,
        };
        let target = match (&picked, entity_target_name.as_deref()) {
            (Some(CrosshairPick::Block(hit)), _) => self.live.as_ref().and_then(|live| {
                let (position, block_state) = live.looking_at_block.as_ref()?;
                (*position == hit.block_pos).then_some(DebugTarget::Block {
                    position: *position,
                    block_state,
                    nbt: None,
                })
            }),
            (Some(CrosshairPick::Entity(hit)), Some(entity_id)) => {
                self.live.as_ref().and_then(|live| {
                    let tracked = live.world.entities.get(&hit.entity_id)?;
                    Some(DebugTarget::Entity {
                        entity_id,
                        position: tracked.pos,
                        nbt: None,
                    })
                })
            }
            _ => None,
        };
        let permitted = self
            .live
            .as_ref()
            .is_some_and(|live| live.permission_level >= 2);
        // `hasControlDown()`, not `keys.sprint`: sprint is a rebindable action
        // and `key.drop` must not change meaning when the player moves it.
        let ctrl_held = control_held(self.gui_modifiers, self.modifiers);
        let ui_translations = &self.ui.translations;
        let localize_debug = |key: &str, fallback: &str| -> String {
            ui_translations
                .get(key)
                .cloned()
                .unwrap_or_else(|| fallback.to_owned())
        };
        for event in self.input_router.route_bound_inputs_localized(
            Some(code),
            &bound,
            state,
            ctrl_held,
            player,
            target,
            permitted,
            Some(&localize_debug),
        ) {
            if !self.paused
                || matches!(
                    event,
                    WindowInputEvent::DebugChord(_)
                        | WindowInputEvent::SetDebugOverlayVisible(_)
                        | WindowInputEvent::SetTabListVisible(false)
                )
            {
                self.apply_window_input(event);
            }
        }
        if code == KeyCode::F3 || f3_chord_pressed {
            return;
        }
        if pressed && !self.has_gameplay_modal() && self.claims_keybind_matches(&input_name) {
            self.open_or_toggle_claims_ui();
            return;
        }
        // Proximity voice (`VCR1`), the two Megu `KeyMapping`s: push-to-talk is
        // a *hold*, so both edges land here and only in gameplay — a screen, the
        // chat bar or a pause all count as "not gameplay", the same gate every
        // vanilla binding takes. Neither key returns early: a physical key may
        // also carry a vanilla mapping, and a swallowed *release* would latch
        // that action just like a swallowed press would.
        if !self.has_gameplay_modal() {
            if self.megu_keybind_matches(KEYBIND_VOICE_PTT, KEYBIND_VOICE_PTT_DEFAULT, &input_name)
            {
                self.voice_ptt_held = pressed;
            } else if pressed
                && self.ui.settings.audio.proximity_voice_enabled
                && self.megu_keybind_matches(
                    KEYBIND_VOICE_MUTE,
                    KEYBIND_VOICE_MUTE_DEFAULT,
                    &input_name,
                )
            {
                self.toggle_voice_mic_mute();
            }
        }
        self.apply_bound_gameplay(&input_name, &bound, pressed);
        match code {
            // Vanilla F1 (`Options.hideGui`) has no `KeyMapping` — it is a
            // raw key in `Minecraft`, so it stays a raw key here.
            KeyCode::F1 if pressed && !self.paused => {
                self.ui.hud.hud_hidden = !self.ui.hud.hud_hidden;
            }
            KeyCode::Escape if pressed => {
                // Vanilla close order: chat (handled before this point) ->
                // container/inventory screen -> advancements overlay ->
                // pause menu -> UI back-navigation on non-HUD screens.
                if self.close_container_surface() {
                    return;
                }
                if self.advancements_open() {
                    self.toggle_advancements();
                    return;
                }
                if self.ui.screen == Screen::Statistics {
                    for action in self
                        .ui
                        .handle_input(UiInputEvent::KeyPressed(UiKey::Escape))
                    {
                        self.apply_ui_action(&action, event_loop);
                    }
                    self.maybe_regrab();
                    return;
                }
                if self.ui.screen == Screen::InGameHud || self.paused {
                    self.paused = !self.paused;
                    if self.paused {
                        self.camera_controller.set_zoomed(false);
                        if let Some(event) = self.input_router.release_held_keys() {
                            self.apply_window_input(event);
                        }
                        // The pause menu opens through the one transition
                        // owner, so no container/creative/book/shader surface
                        // can stay alive underneath it.
                        self.transition_to_ui_screen(Screen::Pause);
                    } else {
                        for action in self
                            .ui
                            .handle_input(UiInputEvent::KeyPressed(UiKey::Escape))
                        {
                            self.apply_ui_action(&action, event_loop);
                        }
                    }
                    self.maybe_regrab();
                } else {
                    for action in self
                        .ui
                        .handle_input(UiInputEvent::KeyPressed(UiKey::Escape))
                    {
                        self.apply_ui_action(&action, event_loop);
                    }
                }
            }
            _ => {
                if pressed && self.ui_wants_input() {
                    if let Some(key) = ui_key(code) {
                        let actions = self.ui.handle_input(UiInputEvent::KeyPressed(key));
                        for action in actions {
                            self.apply_ui_action(&action, event_loop);
                        }
                    }
                }
            }
        }
    }

    pub(in crate::window) fn apply_window_input(&mut self, event: WindowInputEvent) {
        match event {
            WindowInputEvent::SetDebugOverlayVisible(visible) => {
                self.show_diagnostics = visible;
            }
            WindowInputEvent::DebugChord(action) => {
                self.show_diagnostics = self.input_router.debug_chords.show_debug_overlay;
                match action {
                    DebugChordAction::ChatFeedback(message) => {
                        if let Some(live) = &mut self.live {
                            live.push_chat_line(message.clone());
                        } else {
                            self.ui.hud.chat_lines.push(message.clone());
                            // Keep the styled mirror index-parallel: a missing
                            // entry would disable component styles for every
                            // later line.
                            self.ui
                                .hud
                                .chat_input
                                .screen_lines
                                .push(megu_ui::hud_widgets::ChatLine::default());
                        }
                        self.debug_messages.push(message);
                    }
                    DebugChordAction::HelpLines(lines) => {
                        if let Some(live) = &mut self.live {
                            for line in &lines {
                                live.push_chat_line(line.clone());
                            }
                        } else {
                            self.ui.hud.chat_lines.extend(lines.iter().cloned());
                            for _ in 0..lines.len() {
                                self.ui
                                    .hud
                                    .chat_input
                                    .screen_lines
                                    .push(megu_ui::hud_widgets::ChatLine::default());
                            }
                        }
                        self.debug_messages.extend(lines);
                    }
                    DebugChordAction::ClearChat => {
                        self.debug_messages.clear();
                        self.ui.hud.chat_lines.clear();
                        self.ui.hud.chat_input.screen_lines.clear();
                        if let Some(live) = &mut self.live {
                            live.clear_chat_log();
                        }
                    }
                    DebugChordAction::ClipboardCommand(command) => {
                        self.clipboard.set_text(&command);
                    }
                    DebugChordAction::SendGameModeCommand(mode) => {
                        if let Some(live) = &mut self.live {
                            live.send_chat(&format!("/gamemode {}", mode.command_name()));
                        }
                    }
                    DebugChordAction::ReloadChunks => {
                        if let Some(live) = &mut self.live {
                            live.rebuild_loaded_sections_for_lighting(
                                self.camera.position,
                                self.ui.settings.video.view_distance,
                            );
                        }
                    }
                    DebugChordAction::ReloadResourcePacks => {
                        // Vanilla `F3 + T` (`reloadResourcePacks`): re-scan the
                        // JAR/assets/resource-pack layers and re-upload the
                        // block/GUI atlases without touching the window,
                        // device, or the live connection.
                        let scheduled = self.reload_debug_assets();
                        self.debug_messages.push(
                            if scheduled {
                                "Resource reload scheduled"
                            } else {
                                "Resource reload unavailable"
                            }
                            .to_owned(),
                        );
                    }
                }
                if self.debug_messages.len() > 100 {
                    let excess = self.debug_messages.len() - 100;
                    self.debug_messages.drain(..excess);
                }
                let chat_limit = self.ui.settings.qol.chat_history_lines.clamp(100, 5000);
                if self.ui.hud.chat_lines.len() > chat_limit {
                    let excess = self.ui.hud.chat_lines.len() - chat_limit;
                    self.ui.hud.chat_lines.drain(..excess);
                }
            }
            WindowInputEvent::SelectHotbar(slot) => {
                let slot = slot.min(8);
                if let Some(live) = &mut self.live {
                    // `Player.tick`: reset the ticker only when the held item
                    // type changed (`!ItemStack.isSameItem`), not on switching
                    // between two empty slots or two stacks of the same item.
                    let previous_item = live
                        .item_in_hand(LiveSession::MAIN_HAND)
                        .map(str::to_owned);
                    live.hud.selected_slot = usize::from(slot);
                    if megu_core::combat::should_reset_attack_ticker(
                        previous_item.as_deref(),
                        live.item_in_hand(LiveSession::MAIN_HAND),
                    ) {
                        live.reset_attack_strength_ticker();
                    }
                    live.sync_hud_map();
                    live.hud_revision += 1;
                    live.set_carried_item(i32::from(slot));
                    live.sync_hud_to(&mut self.ui.hud);
                } else {
                    self.ui.hud.selected_slot = usize::from(slot);
                }
            }
            WindowInputEvent::SetTabListVisible(visible) => {
                self.ui.hud.show_player_list = visible;
                if let Some(live) = &mut self.live {
                    live.hud_revision += 1;
                }
            }
            WindowInputEvent::SwapOffhand => {
                if let Some(live) = &mut self.live {
                    live.swap_offhand();
                }
            }
            WindowInputEvent::DropItem { entire_stack } => {
                if let Some(live) = &mut self.live {
                    live.drop_item(entire_stack);
                }
            }
            WindowInputEvent::OpenChat { slash_prefill } => {
                // Vanilla `T`/`/` open the chat/command bar; the pointer is
                // released for text entry like a server screen.
                self.close_container_surface();
                let mut bar = ZshCommandBar::new();
                if slash_prefill {
                    bar.push_char('/');
                }
                self.chat_bar = Some(bar);
                self.clear_gameplay_controls();
                self.refresh_chat_suggestions();
                self.set_cursor_grab(false);
            }
            WindowInputEvent::SortInventory => {
                // Opt-in Quick Stack runs on the same inventory key, before
                // the sort: every player stack whose item the open container
                // already holds is quick-moved into it through the vanilla
                // shift-click mode, so the server applies the move. While the
                // gate is off — vanilla — nothing is planned or sent.
                self.quick_stack_open_container();
                // InventoryTweaks-style QoL sort: hovered slot picks its
                // region (container vs player inventory), otherwise the
                // schema default applies. Local-only — the next server
                // `container_set_content` refresh owns the truth.
                //
                // Sorting is an opt-in, so while it is off the key is a
                // silent no-op: no local mutation and no status line. Vanilla
                // 1.21.1 has no sort action at all, so an unconfigured client
                // must not even acknowledge the press.
                if self.inventory_sort.enabled {
                    if self.live.is_some() && self.container_screen.is_some() {
                        self.status_line("Sort unavailable: server inventory is authoritative");
                    } else if let Some(screen) = &mut self.container_screen {
                        let range = match screen.hovered_slot {
                            Some(index) => self.inventory_sort.slot_range_for(screen, index),
                            None => self.inventory_sort.default_sort_range(screen),
                        };
                        self.inventory_sort.sort_container_range(screen, range);
                    }
                }
            }
            WindowInputEvent::OpenInventory => {
                // Vanilla `Minecraft.handleKeybinds`: `key.inventory` opens the
                // creative catalog instead of the survival inventory while the
                // player is in creative mode. Both devices emit this event, so
                // the rule lives once, here — the keyboard and a mouse button
                // rebound to `key.inventory` open the same surface.
                if self.live.as_ref().is_some_and(|live| live.game_mode == 1)
                    && self.container_screen.is_none()
                {
                    if self.creative_inventory.is_some() {
                        self.close_creative_inventory();
                    } else {
                        self.open_creative_inventory();
                    }
                    return;
                }
                if self.own_inventory_open {
                    self.close_own_inventory();
                } else if !self.close_container_surface() {
                    self.open_own_inventory();
                }
            }
            WindowInputEvent::OpenAdvancements => {
                self.toggle_advancements();
            }
            WindowInputEvent::RecipeBrowserFocus(focus) => {
                // Re-verify the hovered stack here — a stale event can
                // never open a detail view for an item that is not under
                // the cursor (the key path checks before emitting too).
                if let Some(item) = self.overlay_focused_item() {
                    self.open_recipe_browser_focused(&item, focus);
                }
            }
        }
        // `OpenChat` (and any future input event that opens a text
        // surface) toggles IME allow state — keep the headless
        // `dispatch_input` path consistent with the windowed one.
        self.update_ime();
    }

    pub(in crate::window) fn apply_ui_action(&mut self, action: &UiAction, event_loop: &ActiveEventLoop) {
        match action {
            UiAction::QuitGame => self.begin_graceful_exit(event_loop),
            other => self.dispatch_ui_action(other),
        }
    }
}
