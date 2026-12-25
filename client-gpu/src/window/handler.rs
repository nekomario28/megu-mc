// SPDX-License-Identifier: LGPL-3.0-or-later
//! `winit` integration: the `ApplicationHandler` event loop surface, extent bookkeeping and focus policy.

use super::*;

impl ApplicationHandler for GpuApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.active.is_none() && self.fatal.is_none() {
            if let Err(err) = self.init_gpu(event_loop) {
                self.fatal = Some(err);
                event_loop.exit();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => self.begin_graceful_exit(event_loop),
            WindowEvent::Moved(_) => self.refresh_monitor_refresh_hz(),
            WindowEvent::Resized(size) => {
                self.refresh_monitor_refresh_hz();
                self.reconfigure(size);
            }
            WindowEvent::Occluded(occluded) => self.occluded = occluded,
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                // Fractional HiDPI (e.g. Wayland 125%/150%): clamp into a
                // sane range and reconfigure — a `Resized` follows on
                // platforms where the physical size actually moved, and a
                // no-op reconfigure is cheap where it did not.
                self.scale_factor = scale_factor.clamp(0.5, 4.0);
                self.refresh_monitor_refresh_hz();
                let size = self
                    .active
                    .as_ref()
                    .map(|active| active.window.inner_size());
                if let Some(size) = size {
                    self.reconfigure(size);
                }
            }
            WindowEvent::Focused(focused) => {
                self.focused = focused;
                if !focused {
                    // Tiling-WM workspace switch (Hyprland/Sway/Niri/i3):
                    // the policy forgets the grab request, the grab and
                    // hidden cursor release cleanly, and any live
                    // composition state drops so a cancelled preedit can
                    // never corrupt input on return.
                    self.tiling_grab_policy.focus_lost();
                    self.keys = Keys::default();
                    self.left_mouse_held = false;
                    self.right_mouse_held = false;
                    // The push-to-talk release never arrives once the window
                    // lost focus, so the hold is dropped here rather than
                    // leaving the microphone gate open.
                    self.voice_ptt_held = false;
                    self.gui_modifiers = 0;
                    self.gui_left_held = false;
                    self.gui_right_held = false;
                    if let Some(live) = &mut self.live {
                        live.cancel_mining();
                        live.release_item_use();
                    }
                    self.modifiers = ModifiersState::empty();
                    if let Some(event) = self.input_router.release_held_keys() {
                        self.apply_window_input(event);
                    }
                    self.camera_controller.set_zoomed(false);
                    self.set_cursor_grab(false);
                    self.ime_state.on_disabled();
                    // Vanilla `Options.pauseOnLostFocus` (toggled by `F3 + P`):
                    // a singleplayer session opens the pause screen, while a
                    // server session keeps running. Toggled off, focus loss
                    // leaves the world exactly as it was.
                    self.pause_for_lost_focus();
                } else {
                    self.refresh_monitor_refresh_hz();
                    self.tiling_grab_policy.focus_gained();
                    // Re-arm only while the policy agrees the pointer is
                    // inside — tiling WMs can focus a window without
                    // moving the pointer into it, and grabbing then
                    // would swallow the desktop's cursor.
                    if self.tiling_grab_policy.request_grab() {
                        self.maybe_regrab();
                    }
                }
            }
            WindowEvent::CursorEntered { .. } => {
                self.tiling_grab_policy.pointer_entered();
                // Pointer re-entry onto a focused game window (tiling WM
                // mouse-follows-focus, Alt+Tab back onto the window)
                // re-arms the grab exactly like focus gain does.
                if self.tiling_grab_policy.request_grab() {
                    self.maybe_regrab();
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.tiling_grab_policy.pointer_left();
                self.set_cursor_grab(false);
            }
            WindowEvent::DroppedFile(path) => {
                self.record_dropped_file(&path);
            }
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
            }
            WindowEvent::Ime(ime) => {
                // The composed string routes through the same text
                // surface as `Key::Character` input — a platform echo
                // of the commit as `KeyEvent.text` is swallowed
                // downstream. Preedit/cursor state is tracked in
                // `ime_state` so cancels and focus loss stay clean.
                if let Some(committed) = self.on_ime_event(ime) {
                    for action in self.committed_text_actions(&committed) {
                        self.apply_ui_action(&action, event_loop);
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    self.update_gui_key(code, event.state);
                }
                if self.ui.sign_editor.is_some() {
                    self.sign_editor_key(&event, event_loop);
                } else if self.chat_bar.is_some() {
                    self.chat_bar_key(&event, event_loop);
                } else if let PhysicalKey::Code(code) = event.physical_key {
                    if !event.repeat {
                        self.handle_key(code, event.state, event_loop);
                        // Text entry for UI screens (the recipe browser's
                        // search field and its `r`/`u`/`p`/`+` item keys
                        // all ride `CharTyped`, which winit reports via
                        // `event.text`). A payload that only echoes the
                        // `Ime::Commit` delivered moments ago must not
                        // insert twice.
                        if event.state == ElementState::Pressed
                            && (self.ui_wants_input()
                                || self.text_input_active()
                                || self.book_editor.is_some()
                                || self
                                    .container_screen
                                    .as_ref()
                                    .is_some_and(|screen| screen.rename_focused))
                        {
                            if let Some(text) = &event.text {
                                if !self.swallow_ime_echo(text) {
                                    if self
                                        .container_screen
                                        .as_ref()
                                        .is_some_and(|screen| screen.rename_focused)
                                    {
                                        for action in self.committed_text_actions(text) {
                                            self.apply_ui_action(&action, event_loop);
                                        }
                                    } else if let Some(book) = self.book_editor.as_mut() {
                                        for ch in text.chars().filter(|c| !c.is_control()) {
                                            book.type_char(ch);
                                        }
                                    } else if self.creative_inventory.is_some() {
                                        for action in self.committed_text_actions(text) {
                                            self.apply_ui_action(&action, event_loop);
                                        }
                                    } else {
                                        for ch in text.chars().filter(|c| !c.is_control()) {
                                            for action in
                                                self.ui.handle_input(UiInputEvent::CharTyped(ch))
                                            {
                                                self.apply_ui_action(&action, event_loop);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse_pos = (position.x as i32, position.y as i32);
                if self.cursor_grabbed
                    && !self.paused
                    && !self.ui.settings.vanilla.raw_mouse_input
                {
                    if let Some((prev_x, prev_y)) = self.last_grabbed_cursor_pos {
                        self.pending_mouse_delta.0 += position.x - prev_x;
                        self.pending_mouse_delta.1 += position.y - prev_y;
                    }
                    self.last_grabbed_cursor_pos = Some((position.x, position.y));
                } else {
                    self.last_grabbed_cursor_pos = None;
                }
                if self.ui_wants_input() {
                    let actions = self.ui.handle_input(UiInputEvent::MouseMove {
                        x: position.x as i32,
                        y: position.y as i32,
                    });
                    for action in actions {
                        self.apply_ui_action(&action, event_loop);
                    }
                }
                self.container_cursor_moved();
                self.creative_cursor_moved();
            }
            WindowEvent::MouseInput { state, button, .. } => {
                // Key Binds capture owns the next mouse button: it becomes the
                // action's binding (vanilla `KeyBindsList` accepts a mouse
                // click as a binding) and the click must not also land on a
                // widget underneath.
                if let Some(id) = self.ui.capturing_keybind_id.clone() {
                    if state == ElementState::Pressed {
                        let input = mouse_button_input_name(button);
                        if self.ui.rebind_key(&id, input) {
                            self.dispatch_ui_action(&UiAction::SettingsChanged);
                        }
                    }
                    // The rest of this arm is pointer routing the capture owns;
                    // only the IME settle at the end of the handler still has
                    // to run, so it is repeated here instead of returning
                    // straight out.
                    self.update_ime();
                    return;
                }
                if button == MouseButton::Left {
                    self.gui_left_held = state == ElementState::Pressed;
                } else if button == MouseButton::Right {
                    self.gui_right_held = state == ElementState::Pressed;
                }
                // The held attack/use flags follow the *actions* the live
                // binding model puts on this button, not the button itself, so
                // `key.attack` on `Mouse4` keeps mining while held and an
                // unbound left click stops attacking.
                let bound = self.bound_mouse_inputs(button);
                if bound.has(VanillaAction::Attack) {
                    self.left_mouse_held = state == ElementState::Pressed;
                }
                if bound.has(VanillaAction::UseItem) {
                    self.right_mouse_held = state == ElementState::Pressed;
                }
                if self.shader_options_open
                    && button == MouseButton::Left
                    && state == ElementState::Pressed
                {
                    let (w, h) = self
                        .active
                        .as_ref()
                        .map_or((0, 0), |a| (a.size.width, a.size.height));
                    let action = self.ui.shader_packs.pointer_action(
                        w,
                        h,
                        self.mouse_pos.0,
                        self.mouse_pos.1,
                    );
                    if let Some(action) = action {
                        let selection = self.ui.shader_packs.apply_action(action);
                        if let Some(selection) = selection {
                            self.apply_shader_screen_selection(selection);
                        }
                    }
                } else if self.ui.sign_editor.is_some()
                    && button == MouseButton::Left
                    && state == ElementState::Pressed
                {
                    let (w, h) = self
                        .active
                        .as_ref()
                        .map_or((0, 0), |a| (a.size.width, a.size.height));
                    let scale = ((h as f32 / 360.0).floor() as i32)
                        .clamp(1, 4)
                        .min(((w as f32 / 320.0).floor() as i32).max(1));
                    let done_x = (self.mouse_pos.0 - w as i32 / 2).abs() <= 28 * scale;
                    let done_y = self.mouse_pos.1 >= h as i32 / 2 + 15 * scale
                        && self.mouse_pos.1 <= h as i32 / 2 + 33 * scale;
                    if done_x && done_y {
                        self.finish_sign_editor(true);
                    }
                } else if self.book_editor.is_some()
                    && button == MouseButton::Left
                    && state == ElementState::Pressed
                {
                    let (w, h) = self
                        .active
                        .as_ref()
                        .map_or((0, 0), |a| (a.size.width, a.size.height));
                    // The editor paints its panel, buttons and hit test from
                    // the same GUI-unit rectangles, so the pointer is mapped in
                    // once through `GuiSpace` instead of comparing framebuffer
                    // pixels against hand-derived bands.
                    let space =
                        GuiSpace::from_physical(w as f32, h as f32, self.ui.effective_scale(h));
                    let (x, y) = self.mouse_pos;
                    let target = space.and_then(|space| {
                        self.book_editor
                            .as_ref()
                            .and_then(|book| book.hit_test_button_device(space, x, y))
                    });
                    if let (Some(editor), Some(target)) = (self.book_editor.as_mut(), target) {
                        if let Some(action) = editor.click_button(target) {
                            self.dispatch_book_action(action);
                        }
                    }
                } else if self.creative_inventory.is_some()
                    && matches!(
                        button,
                        MouseButton::Left | MouseButton::Right | MouseButton::Middle
                    )
                {
                    // The creative panel owns all three vanilla pointer buttons:
                    // left/right place and split, middle is the pick gesture.
                    self.creative_mouse_input(state, button);
                } else if state == ElementState::Pressed
                    && button == MouseButton::Left
                    && self.live.as_ref().is_some_and(LiveSession::is_sleeping)
                {
                    let (x, y) = self.mouse_pos;
                    let (w, h) = self
                        .active
                        .as_ref()
                        .map_or((0, 0), |a| (a.size.width, a.size.height));
                    // Same `GuiSpace` the bed overlay paints through, so the
                    // leave-bed control is where it is drawn at every scale.
                    let overlay = megu_ui::gameplay_screens::BedSleepOverlay { visible: true };
                    let leave =
                        GuiSpace::from_physical(w as f32, h as f32, self.ui.effective_scale(h))
                            .is_some_and(|space| overlay.click_device(space, x, y));
                    if leave {
                        self.leave_bed();
                    }
                } else if self.container_screen.is_some() && !self.container_suspended_for_recipe {
                    self.container_mouse_input(state, button);
                    // A recipe-book click can emit two serverbound packets
                    // (`recipe_book_seen_recipe` + `place_recipe`): the screen
                    // queues the second, and it is dispatched once the click
                    // path has released its screen borrow.
                    self.flush_container_pending_actions();
                } else if self.cursor_grabbed && !self.has_gameplay_modal() {
                    // Grabbed in-game clicks: crosshair dig/place/attack
                    // dispatch into the live session.
                    self.world_mouse_input(state, button);
                } else if state == ElementState::Pressed && button == MouseButton::Left {
                    // Vanilla chat screen: a click on a styled chat run carries
                    // out that run's `clickEvent` (or inserts its `insertion`
                    // under Shift) before the screen's own background handling.
                    let consumed = self.chat_bar.is_some()
                        && self.chat_component_click(shift_held(self.gui_modifiers, self.modifiers));
                    if !consumed {
                        if self.ui_wants_input() {
                            let (x, y) = self.mouse_pos;
                            let actions = self.ui.handle_input(UiInputEvent::Click { x, y });
                            if !actions.is_empty() {
                                if let Some(live) = &mut self.live {
                                    live.play_ui_click();
                                }
                            }
                            for action in actions {
                                self.apply_ui_action(&action, event_loop);
                            }
                        } else {
                            self.maybe_regrab();
                        }
                    }
                }
                // `Screen.mouseReleased`: the left button coming up ends a
                // slider drag — vanilla `AbstractSliderButton.mouseReleased`
                // stops feeding the track and keeps the value the last drag
                // step produced. Forwarded unconditionally so a captured track
                // is released even if the release lands over another widget.
                if state == ElementState::Released && button == MouseButton::Left {
                    let (x, y) = self.mouse_pos;
                    for action in self.ui.pointer_up(x, y) {
                        self.apply_ui_action(&action, event_loop);
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let delta_y = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, y) => f64::from(y),
                    winit::event::MouseScrollDelta::PixelDelta(pos) => {
                        scroll_pixels_to_lines(pos.y, self.scale_factor)
                    }
                };
                let steps = resolve_scroll_steps(
                    &mut self.scroll_accum_y,
                    delta_y,
                    self.ui.settings.vanilla.mouse_wheel_sensitivity,
                    self.ui.settings.vanilla.discrete_mouse_scroll,
                );
                if steps != 0 && self.chat_bar.is_some() {
                    if steps > 0 {
                        self.ui.chat_scroll.scroll_back(steps as usize);
                    } else {
                        self.ui.chat_scroll.scroll_by(steps.unsigned_abs() as usize);
                    }
                    return;
                }
                if steps != 0
                    && matches!(
                        self.ui.screen,
                        Screen::RecipeBrowser | Screen::ModManager | Screen::ResourcePacks
                    )
                {
                    let key = if steps > 0 { UiKey::Up } else { UiKey::Down };
                    for _ in 0..steps.unsigned_abs().min(64) {
                        for action in self.ui.handle_input(UiInputEvent::KeyPressed(key)) {
                            self.apply_ui_action(&action, event_loop);
                        }
                    }
                    return;
                }
                if self.scroll_menu_from_wheel(delta) {
                    return;
                }
                if steps != 0
                    && self.container_screen.is_some()
                    && self
                        .recipe_overlay_regions
                        .iter()
                        .any(|region| region.contains(self.mouse_pos.0, self.mouse_pos.1))
                {
                    let (w, h) = self
                        .active
                        .as_ref()
                        .map_or((0, 0), |active| (active.size.width, active.size.height));
                    let key = if steps > 0 { UiKey::Up } else { UiKey::Down };
                    for _ in 0..steps.unsigned_abs().min(64) {
                        for action in
                            self.ui
                                .recipe_browser
                                .handle_input(UiInputEvent::KeyPressed(key), w, h)
                        {
                            self.dispatch_recipe_browser_action(&action);
                        }
                    }
                    return;
                }
                if steps != 0 {
                    if let Some(creative) = self.creative_inventory.as_mut() {
                        // Vanilla `CreativeModeInventoryScreen.mouseScrolled` →
                        // `fpi$b.a(float, double)`: one fraction step per notch,
                        // snapped onto the page.
                        creative.scroll_wheel(-f64::from(steps));
                        return;
                    }
                }
                if steps != 0 && self.scroll_container_selector(steps) {
                    return;
                }
                if !self.cursor_grabbed && !self.paused && self.container_scroll_tweak(steps) {
                    return;
                }
                // Grabbed scroll cycles the held hotbar slot (vanilla
                // `mouseScrolling$scrollHotbar`).
                if self.cursor_grabbed && !self.paused && self.live.is_some() && steps != 0 {
                    let current = i32::from(self.input_router.active_hotbar_slot);
                    let next = (current - steps).rem_euclid(9) as u8;
                    self.apply_window_input(WindowInputEvent::SelectHotbar(next));
                }
            }
            WindowEvent::RedrawRequested => self.render_frame(),
            _ => {}
        }
        // Text-entry state changes arrive through this single funnel —
        // clicks focusing fields, Escape closing the chat bar, screen
        // navigations — so the IME allow flag always settles here.
        self.update_ime();
    }

    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: DeviceId,
        event: DeviceEvent,
    ) {
        // Raw mouse deltas drive the camera while grabbed — unaffected by
        // cursor clamping at screen edges. Deltas accumulate rather than
        // applying per event: `render_frame` latches the summed delta at
        // the top of the frame, so a 1000 Hz motion stream during a
        // WaitUntil sleep costs zero camera math until the pose is read.
        if let DeviceEvent::MouseMotion { delta } = event {
            if self.cursor_grabbed && !self.paused && self.ui.settings.vanilla.raw_mouse_input {
                self.pending_mouse_delta.0 += delta.0;
                self.pending_mouse_delta.1 += delta.1;
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.fatal.is_some() {
            event_loop.exit();
            return;
        }
        self.poll_mod_sync_worker();
        // Completed background disk work (settings/options writes, folder and
        // mod-profile jobs, directory listings) lands here, off the frame path.
        self.poll_disk_lane();
        // Vanilla-JAR bootstrap poll is cheap and non-blocking; it runs
        // even while occluded so a download finishing in the background
        // still lands `Ready` and re-arms asset discovery.
        self.poll_vanilla_bootstrap();
        self.poll_vanilla_assets_bootstrap();
        // The 1.21.1 block table and the singleplayer launch worker are the
        // two other background lanes a first launch depends on; both are polled
        // here so neither a download nor a `megu` spawn ever runs on this
        // thread.
        self.poll_server_blocks_bootstrap();
        self.poll_pending_singleplayer_launch();
        self.poll_missing_dependency_workers();
        self.poll_plamo_worker();
        self.poll_live_mod_sync_diff();
        // Reap a dead share worker + keep guest-connected flags fresh.
        self.poll_friend_share();
        if self.occluded && !occlusion_sleep_disabled() {
            // Zero-GPU sleep: no redraw requests at all. A slow tick keeps
            // the live session polled until the surface un-occludes.
            self.poll_live_in_background();
            let wake = Instant::now() + OCCLUDED_TICK;
            event_loop.set_control_flow(ControlFlow::WaitUntil(wake));
            return;
        }
        // The effective cap drops to `background_fps_limit` while unfocused
        // (the RenderConfig rule); WaitUntil holds the loop to it. Calling
        // `request_redraw` before the deadline would let a 1000 Hz input
        // event stream bypass the cap and storm redundant redraws.
        // VSync stays strictly controlled by the Vanilla `VSync` option;
        // `Match Monitor` resolves the OS monitor Hz safely and paces via
        // WaitUntil even when VSync is OFF.
        let present_vsync = self.render_config.vsync;
        // On Wayland, `winit::Window::request_redraw()` waits for a compositor
        // `wl_surface.frame` callback (VSync cadence) even when the swapchain
        // uses `Immediate`/`Mailbox`. When VSync is OFF and the window is
        // focused & visible, drive `render_frame()` directly here so both
        // Unlimited and low-latency WaitUntil caps (manual or Match Monitor)
        // run without VSync blocking.
        let wayland_direct_uncapped = !present_vsync
            && self.focused
            && self.policy.display == crate::DisplayServerKind::Wayland;
        let cap = self
            .render_config
            .effective_fps_cap_for_monitor(self.focused, self.monitor_refresh_hz);
        if cap > 0 {
            let deadline = self.frame_start + Duration::from_secs_f64(1.0 / f64::from(cap));
            if Instant::now() < deadline {
                event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
                return;
            }
            if wayland_direct_uncapped {
                self.render_frame();
                let next = self.frame_start + Duration::from_secs_f64(1.0 / f64::from(cap));
                event_loop.set_control_flow(ControlFlow::WaitUntil(next));
                return;
            }
            // Deadline reached: request one redraw and sleep until it
            // fires — a capped loop never enters `Poll` spin.
            if let Some(active) = &self.active {
                active.window.request_redraw();
            }
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }
        if wayland_direct_uncapped {
            self.render_frame();
            event_loop.set_control_flow(ControlFlow::Poll);
            return;
        }
        if let Some(active) = &self.active {
            active.window.request_redraw();
        }
        // Wayland frame-callback starvation: a requested redraw that never
        // gets dispatched means the compositor is throttling this surface
        // (fully occluded/unmapped — winit only re-emits RedrawRequested
        // after a wl_surface.frame callback). Spinning `Poll` here burns a
        // core at ~1.5M `about_to_wait` iterations/sec doing nothing, so
        // after 500 ms without a delivered frame fall back to a slow wake
        // tick; when callbacks resume, `frame_start` refreshes and Poll
        // pacing returns automatically.
        if self.frame_start.elapsed() > Duration::from_millis(500) {
            self.poll_live_in_background();
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(33),
            ));
        } else {
            event_loop.set_control_flow(ControlFlow::Poll);
        }
    }
}

/// `true` when `size` can drive a swapchain configuration and a present.
///
/// A minimized Windows window reports `0x0`; DXGI `ResizeBuffers` and
/// `vkCreateSwapchainKHR` both reject a zero extent, so this one predicate
/// owns the answer for the configure path ([`GpuApp::reconfigure`]) and the
/// present path ([`GpuApp::render_viewport`]).
pub(in crate::window) fn extent_is_presentable(size: PhysicalSize<u32>) -> bool {
    size.width > 0 && size.height > 0
}

/// Store the extent the window reported and answer whether it can be
/// configured.
///
/// The collapsed size *must* land in `active.size`: the present gate reads
/// it, so keeping the last non-zero extent would leave the frame acquiring a
/// `0x0` swapchain. `false` means "recorded, but no valid configuration
/// exists — keep the previous one and skip GPU work".
pub(in crate::window) fn record_window_extent(active: &mut PhysicalSize<u32>, size: PhysicalSize<u32>) -> bool {
    *active = size;
    extent_is_presentable(size)
}

/// The effective surface configuration for the current size/caps under the
/// detected display server's [`DisplayPresentationPolicy`].
pub(in crate::window) fn surface_config_for(
    vsync: bool,
    fps_cap: u32,
    policy: &DisplayPresentationPolicy,
    surface_format: wgpu::TextureFormat,
    size: PhysicalSize<u32>,
    caps: &wgpu::SurfaceCapabilities,
) -> wgpu::SurfaceConfiguration {
    wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | if caps.usages.contains(wgpu::TextureUsages::COPY_SRC) {
                wgpu::TextureUsages::COPY_SRC
            } else {
                wgpu::TextureUsages::empty()
            },
        format: surface_format,
        color_space: wgpu::SurfaceColorSpace::Auto,
        width: size.width.max(1),
        height: size.height.max(1),
        present_mode: present_mode_for(vsync, &caps.present_modes),
        // Policy frame latency: `1` uncapped on Wayland/X11/Windows DX12
        // keeps `Mailbox`/`Immediate` input->photon time minimal; `2`
        // under vsync and on macOS Metal, where the extra buffered frame
        // avoids present stalls. An active FPS cap always drops to `1`
        // so the JIT pacing loop never queues a frame behind present.
        desired_maximum_frame_latency: if fps_cap > 0 {
            policy.frame_latency_capped()
        } else {
            policy.frame_latency(vsync)
        },
        // `Opaque` unlocks direct scanout + VRR wherever the policy asks
        // for it (Wayland, X11, Windows, macOS all do); otherwise honor
        // the surface's own first choice.
        alpha_mode: if policy.prefer_opaque_direct_scanout {
            preferred_alpha_mode(&caps.alpha_modes)
        } else {
            caps.alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto)
        },
        view_formats: vec![],
    }
}
