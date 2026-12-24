//! The single action dispatch point.
//!
//! Every arm mutates the model and nothing else; geometry, focus and the
//! invariant check happen once at the end.

use std::{io, os::unix::process::CommandExt, process::Stdio};

use smithay::{backend::input::InputTime, input::pointer::MotionEvent, utils::SERIAL_COUNTER};

use config::{Config, PointerSetting, Update, repeat_info};
use protocols::{
    background_effect::Capability as BackgroundEffectCapability,
    crownos_background_effects::Capability as CrownosEffectCapability,
    crownos_context::{InteractionKind, RevokeReason},
};

use spacecontrol::animations::spring::SpringProfile;
use windowcontrol::Direction as Cycle;

use crate::backend::Preference;
use crate::input::keyboard::xkb::xkb_config;
use crate::utils::privilege::trusted_executables;
use crate::{
    controls::Control,
    input::shortcuts::{Action, Bindings, WorkspaceRef},
    layout::{Gaps, LayoutOp},
    shell::{morph::Choreography, tile::WindowState},
    state::{
        BackendState, Exit, State,
        interactions::{CloseMethod, SwitchMethod, action_detail},
        launch_target,
        lock_screen::LockReason,
        session_accessibility,
    },
};

impl State {
    /// Runs an action, and tells the context clients which action ran and
    /// that a keybind is the cause of the focus or workspace change it makes.
    /// An action that changes neither does not replace the cause of an
    /// earlier switch.
    pub fn handle_action(&mut self, action: Action) {
        if matches!(action, Action::None) {
            return;
        }
        let origin = self.interaction_origin();
        self.send_interaction(
            InteractionKind::KeybindAction,
            &action_detail(&action),
            origin,
        );
        let overview_was_open = self.overview_is_open();
        self.run_as_switch(SwitchMethod::Keybind, origin, |state| {
            state.run_action(action)
        });
        if !overview_was_open && self.overview_is_open() {
            self.send_interaction(
                InteractionKind::OverviewOpened,
                SwitchMethod::Keybind.as_str(),
                origin,
            );
        }
    }

    fn run_action(&mut self, action: Action) {
        match action {
            Action::None => return,

            Action::Quit => {
                self.common.end_session(Exit::Quit);
                return;
            }

            Action::RestartSession => {
                self.common.end_session(Exit::RestartSession);
                return;
            }

            Action::ReloadConfig => {
                self.apply_config(self.config.current.reload());
            }

            Action::Lock => {
                self.lock_screen(LockReason::Requested);
                return;
            }

            Action::Spawn(argv) => {
                if let Err(err) = self.spawn(&argv) {
                    tracing::warn!(%err, command = %argv.join(" "), "failed to spawn");
                }
            }

            Action::SwitchVt(vt) => {
                // Nothing local changes: the session notifier will pause us and
                // force full redraws when the seat comes back.
                self.backend.switch_vt(vt);
                return;
            }

            Action::CloseWindow => {
                if let Some(window) = self.shell.activated.clone()
                    && let Some(toplevel) = window.toplevel()
                {
                    if let Some(id) = self.window_id_of(&window) {
                        let origin = self.interaction_origin();
                        self.note_close_request(id, CloseMethod::Keybind, origin);
                    }
                    toplevel.send_close();
                }
            }

            Action::Focus(dir) => {
                self.shell.focus_direction(dir.into());
            }
            Action::MoveWindow(dir) => {
                self.shell.move_focused(dir.into());
            }
            Action::FocusOutput(dir) => {
                if let Some(output) = self.shell.output_in_direction(dir.into()) {
                    self.focus_output(output);
                }
            }
            Action::MoveWindowToOutput(dir) => {
                if let Some(output) = self.shell.move_focused_to_output(dir.into()) {
                    self.focus_output(output);
                }
            }

            Action::Workspace(target) => {
                // Switching never lands on an agent workspace; it takes the monitor back
                // to the user's own workspaces.
                if let Some(viewer) = self.focused_agent_view() {
                    self.leave_agent_view(viewer);
                }
                self.shell.switch_workspace(target);
                self.shell.focus_keyboard_on_focused();
            }
            Action::MoveWindowToWorkspace { target, follow } => {
                if self.shell.focused_window_id().is_some() {
                    self.report_window_move(SwitchMethod::Keybind, self.interaction_origin());
                }
                self.shell.move_focused_to_workspace(target, follow);
            }
            Action::CreateWorkspace => {
                if let Some(index) = self
                    .shell
                    .focused_monitor()
                    .map(|monitor| monitor.id())
                    .and_then(|output| self.shell.create_workspace(output))
                {
                    self.shell.switch_workspace(WorkspaceRef::Index(index));
                    self.shell.focus_keyboard_on_focused();
                }
            }
            Action::Control(Control::Brightness(step)) => {
                self.step_focused_brightness(step);
                return;
            }
            Action::Control(control) => {
                self.common.controls.apply(control);
                return;
            }
            Action::RemoveWorkspace => {
                if let Some((output, workspace)) = self
                    .shell
                    .focused_monitor()
                    .map(|monitor| (monitor.id(), monitor.active().id()))
                {
                    self.shell.remove_workspace(output, workspace);
                }
            }

            Action::ToggleFloating => {
                self.shell.toggle_floating();
            }
            Action::ToggleFullscreen => {
                self.shell.toggle_window_state(WindowState::Fullscreen);
            }
            Action::ToggleMaximize => {
                self.shell.toggle_window_state(WindowState::Maximized);
            }
            Action::AndroidBack => {
                if let Some(id) = self.android_window_with_keyboard() {
                    self.send_android_back(id);
                }
                return;
            }

            Action::ToggleWorkspaceMode => {
                self.shell.toggle_workspace_mode();
            }
            Action::SetWorkspaceMode(mode) => {
                self.shell.set_workspace_mode(mode);
            }
            Action::SnapWindow(zone) => {
                self.shell.snap_focused(zone);
            }
            Action::CloseMenu => {
                self.dismiss_menu();
            }

            Action::ResizeSplit(fraction) => {
                self.shell.apply_layout_op(LayoutOp::Grow(fraction));
            }
            Action::PromoteDemote => {
                if let Some(id) = self.shell.focused_window_id() {
                    self.shell.apply_layout_op(LayoutOp::PromoteDemote(id));
                }
            }
            Action::ResetSize => {
                self.shell.apply_layout_op(LayoutOp::ResetSize);
            }

            Action::OpenWorkspaceView => self.shell.open_overview(),
            Action::AgentWorkspace(number) => {
                let watched = self
                    .agent_workspaces
                    .entries()
                    .get(number - 1)
                    .map(|entry| entry.number);
                if let Some(watched) = watched {
                    self.watch_agent_workspace(watched);
                }
            }
            Action::TakeOverAgentWorkspace => {
                if let Some(viewer) = self.focused_agent_view() {
                    self.take_over_watched(viewer);
                }
            }
            Action::LeaveAgentWorkspace => {
                if let Some(viewer) = self.focused_agent_view() {
                    self.leave_agent_view(viewer);
                }
            }
            Action::RevokeAgents => self.stop_all_agent_tasks(),
            Action::CloseWorkspaceView => self.shell.close_overviews(),
            Action::ToggleWorkspaceView => self.shell.toggle_overview(),

            Action::WindowControlNext => self.window_control_advance(Cycle::Forward),
            Action::WindowControlPrevious => self.window_control_advance(Cycle::Backward),
            Action::WindowControlCommit => self.window_control_commit(),
            Action::WindowControlDismiss => self.window_control_dismiss(),

            Action::MoveWorkspaceToOutput(dir) => {
                if let Some(output) = self.shell.move_workspace_to_output(dir.into()) {
                    self.focus_output(output);
                }
            }

            Action::NestedDisconnect(number) => {
                crate::backend::winit::toggle_connection(self, number);
            }
            Action::NestedLid(lid) => match self.backend.preference() {
                Preference::Winit => self.set_lid(lid),
                Preference::Kms => tracing::warn!("nested-lid works only in a nested session"),
            },
        }

        // One place recomputes geometry, one place moves keyboard focus.
        self.shell.refresh();
        self.update_keyboard_focus();
        self.queue_redraw();
    }

    /// Compiles the keymap again from the input settings and sends it to the
    /// focused client. The old keymap stays when the new one does not compile.
    fn apply_keyboard_layout(&mut self) {
        let Some(keyboard) = self.wayland.seat.get_keyboard() else {
            return;
        };
        let xkb = xkb_config(self.config.current.input.swap_caps_and_esc);

        if let Err(error) = keyboard.set_xkb_config(self, xkb) {
            tracing::warn!(%error, "the keymap did not change");
        }
    }

    /// Sends the repeat rate and delay to the keyboard, and so to every
    /// client that already has a `wl_keyboard` (`repeat_info`).
    fn apply_keyboard_repeat(&mut self) {
        let Some(keyboard) = self.wayland.seat.get_keyboard() else {
            return;
        };
        let (rate, delay) = repeat_info(&self.config.current.input);
        keyboard.change_repeat_info(rate, delay);
    }

    /// Applies the mouse and trackpad settings again to each plugged-in
    /// pointer device.
    fn apply_pointer_settings(&mut self) {
        let Some(kms) = self.backend.kms() else {
            return;
        };
        for device in &mut kms.pointer_devices {
            crate::input::libinput::apply_pointer_settings(device, &self.config.current.input);
        }
    }

    /// Brings the seat's keyboard focus in line with the model. The only caller
    /// of `set_focus`.
    ///
    /// Cheap to call on any change and safe to call twice: it compares against
    /// the focus the seat already has and sends nothing when it matches, so the
    /// event loop can run it once per dispatch rather than every mutation
    /// having to remember to.
    pub fn update_keyboard_focus(&mut self) {
        let Some(keyboard) = self.wayland.seat.get_keyboard() else {
            return;
        };
        let target = self.shell.keyboard_focus();
        let previous = keyboard.current_focus();

        if previous == target {
            return;
        }

        tracing::debug!(?target, "keyboard focus moved");
        self.report_keyboard_focus(target.as_ref());
        self.boost_focused(target.as_ref());
        // `wl_data_device.selection` must reach a client before its
        // `wl_keyboard.enter`, and smithay only reports focus after the enter.
        let seat = self.wayland.seat.clone();
        self.offer_selections_to(&seat, target.as_ref());
        self.dismiss_popups_on_focus(previous.as_ref(), target.as_ref());
        keyboard.set_focus(self, target, SERIAL_COUNTER.next_serial());
        self.sync_shortcuts_inhibitors();
        self.release_unfocused_pointer_constraint();
        self.refresh_pointer_constraint();
    }

    /// The same reconcile for the pointer, for the changes no pointer event
    /// comes with: a window mapping under a still cursor, a relayout, a
    /// workspace switch. The surface under the cursor would otherwise never
    /// hear `enter`, and everything addressed to the focus — scroll, and
    /// gestures like pinch, which carry no motion of their own — would keep
    /// going to whatever was under the cursor before.
    ///
    /// Compares the target first, so a dispatch that moved nothing sends
    /// nothing. A grab owns the pointer outright and an open menu holds it for
    /// as long as it is open, so neither is disturbed.
    pub fn update_pointer_focus(&mut self) {
        self.apply_unlock_warp();
        let Some(pointer) = self.wayland.seat.get_pointer() else {
            return;
        };

        let location = self.input.pointer_location;
        if pointer.is_grabbed()
            || self.shell.menus.contains(location)
            || self.input.capture.is_active()
        {
            return;
        }

        // A watched agent workspace owns it the same way. Leaving the client
        // cancels a pinch or a hold it was in the middle of.
        let over_agent_view = self.pointer_over_agent_view(location);
        if over_agent_view {
            self.release_unfocused_pointer_constraint();
            // The leave below cancels an Alt + scroll pinch too; its scale must not carry
            // into the next one.
            self.input.scroll_pinch_scale = None;
        }
        let owned = self.mode_owns_input() || self.shell.lock_screen.is_active() || over_agent_view;

        // The overview owns the pointer outright, so every client is told it
        // left and hears nothing more until it closes. Handing that leave over
        // is also what takes the cursor back: a client that had hidden it has
        // no say over the pointer any more.
        let under = match owned {
            true => {
                if self.input.cursor.reclaim() {
                    self.queue_pointer_redraw();
                }
                None
            }
            false => self.shell.pointer_focus_under(location),
        };
        if pointer.current_focus().as_ref() == under.as_ref().map(|(target, _)| target) {
            return;
        }

        self.track_frame_hover(
            under
                .as_ref()
                .is_some_and(|(target, _)| target.is_decoration()),
        );
        pointer.motion(
            self,
            under,
            &MotionEvent {
                location,
                serial: SERIAL_COUNTER.next_serial(),
                time: InputTime::now(),
            },
        );
        pointer.frame(self);
        self.refresh_pointer_constraint();
    }

    /// Only the presentation half of window rules is retro-applied: a window
    /// floated by hand must not be re-tiled because an unrelated rule was edited.
    pub fn apply_config(&mut self, new: Config) {
        self.input.bindings = Bindings::from_keybinds(&new.keybinds, self.backend.preference());

        self.shell.set_default_mode(new.compositor.layout);
        self.shell.set_gaps(Gaps {
            inner: new.appearance.gaps_inner.into(),
            outer: new.appearance.gaps_outer.into(),
        });
        self.shell
            .set_titlebar_height(new.appearance.titlebar_height.into());
        self.shell
            .set_workspace_animation(SpringProfile::from_config(new.appearance.animations));
        self.shell
            .set_choreography(Choreography::of(new.appearance.minimize_effect));
        self.shell
            .set_primary_output(new.compositor.primary_output.clone());
        self.shell
            .set_workspace_scope(new.compositor.workspace_scope);

        if self.input.cursor.set_theme(&new.appearance.cursor_theme) {
            self.queue_pointer_redraw();
        }
        let access = new.context_access.clone();
        self.config.current = new;
        self.set_context_access(access);
        self.rescope_context_clients(RevokeReason::User);
        self.assign_app_keybinds();
        self.reapply_window_rules();
        self.apply_output_settings();
        self.refresh_output_heads();
        self.sync_background_effect_capabilities();
        self.lock_scene_changed();
        // The next refresh turns the dirty bits above into one relayout.
    }

    /// Keeps the `ext-background-effect-v1` capabilities in step with what the
    /// compositor will actually draw.
    ///
    /// The protocol is explicit that a withdrawn capability stops being applied
    /// "even if it was set before", which is precisely what turning blur off in
    /// the config does — so clients are told, and a panel that was relying on
    /// glass can go back to painting its own background.
    pub fn sync_background_effect_capabilities(&mut self) {
        let blur = self.config.current.appearance.blur;

        self.wayland
            .background_effect_state
            .set_capabilities(if blur {
                BackgroundEffectCapability::Blur
            } else {
                BackgroundEffectCapability::empty()
            });

        // The corner radius, the rim and the shadow are geometry the renderer
        // draws whether or not the blur pipeline exists, so only the blur
        // itself follows the setting. The rim refracts the blurred backdrop, so
        // it goes with it, and so does laying a surface on that backdrop: a
        // client told the blur is gone paints its own edges again. Without a
        // pipeline the surface is still cut by its shape, so it never needs
        // one to be drawn right.
        let mut crownos = CrownosEffectCapability::CornerRadius | CrownosEffectCapability::Shadow;
        crownos.set(
            CrownosEffectCapability::Blur
                | CrownosEffectCapability::Border
                | CrownosEffectCapability::CompositedBlur,
            blur,
        );
        self.wayland
            .crownos_background_effects_state
            .set_capabilities(crownos);
    }

    /// One watched key changed, so only the component that owns it re-runs.
    pub fn apply_update(&mut self, update: Update) {
        tracing::info!(?update, "config changed");
        let config = &mut self.config.current;

        match update {
            Update::DefaultMode(mode) => {
                config.compositor.layout = mode;
                self.shell.set_default_mode(mode);
            }
            Update::FocusFollowsMouse(follows) => config.compositor.focus_follows_mouse = follows,
            Update::PrimaryOutput(primary_output) => {
                self.shell.set_primary_output(primary_output.clone());
                config.compositor.primary_output = primary_output;
            }
            Update::WorkspaceScope(scope) => {
                config.compositor.workspace_scope = scope;
                self.shell.set_workspace_scope(scope);
            }
            Update::WindowRules(rules) => {
                config.window_rules = rules;
                self.reapply_window_rules();
            }
            Update::Gaming(gaming) => config.compositor.gaming = gaming,
            Update::KeyboardRepeatDelay(delay) => {
                config.input.keyboard_repeat_delay = delay;
                self.apply_keyboard_repeat();
            }
            Update::KeyboardRepeatRate(rate) => {
                config.input.keyboard_repeat_rate = rate;
                self.apply_keyboard_repeat();
            }
            Update::SwapCapsAndEsc(swap) => {
                config.input.swap_caps_and_esc = swap;
                self.apply_keyboard_layout();
            }
            Update::Pointer(setting) => {
                let input = &mut config.input;
                match setting {
                    PointerSetting::MouseAcceleration(on) => input.mouse_acceleration = on,
                    PointerSetting::MouseNaturalScroll(on) => input.mouse_natural_scroll = on,
                    PointerSetting::MouseSensitivity(value) => input.mouse_sensitivity = value,
                    PointerSetting::TrackpadNaturalScroll(on) => {
                        input.trackpad_natural_scroll = on;
                    }
                    PointerSetting::TrackpadSensitivity(value) => {
                        input.trackpad_sensitivity = value;
                    }
                }
                self.apply_pointer_settings();
            }

            Update::Outputs(outputs) => {
                config.compositor.outputs = outputs;
                self.apply_output_settings();
                self.refresh_output_heads();
                BackendState::rebuild_deep_color_heads(self);
            }
            Update::OutputLayouts(layouts) => {
                config.compositor.output_layouts = layouts;
                self.apply_output_settings();
                self.refresh_output_heads();
            }

            Update::CustomKeybinds(custom) => {
                config.keybinds.custom_keybinds = custom;
                self.input.bindings =
                    Bindings::from_keybinds(&config.keybinds, self.backend.preference());
                self.assign_app_keybinds();
            }
            Update::AppKeybinds(app_keybinds) => {
                config.keybinds.app_keybinds = app_keybinds;
                self.assign_app_keybinds();
            }
            Update::Launcher(launcher) => {
                config.keybinds.launcher = launcher;
                self.input.bindings =
                    Bindings::from_keybinds(&config.keybinds, self.backend.preference());
                self.assign_app_keybinds();
            }
            Update::DictationChord(dictation) => {
                config.keybinds.dictation = dictation;
                self.assign_app_keybinds();
            }
            Update::DictationHotkey(hotkey) => {
                config.input.dictation_hotkey = hotkey;
                self.assign_app_keybinds();
            }
            Update::Appearance(appearance) => {
                self.shell.set_gaps(Gaps {
                    inner: appearance.gaps_inner.into(),
                    outer: appearance.gaps_outer.into(),
                });
                self.shell
                    .set_titlebar_height(appearance.titlebar_height.into());
                self.shell
                    .set_workspace_animation(SpringProfile::from_config(appearance.animations));
                self.shell
                    .set_choreography(Choreography::of(appearance.minimize_effect));
                self.input.cursor.set_theme(&appearance.cursor_theme);
                config.appearance = appearance;
                self.sync_background_effect_capabilities();
            }
            Update::Display(display) => {
                config.display = display;
                self.apply_output_color();
            }
            Update::Glass(glass) => config.glass = glass,
            Update::Lock(lock) => {
                config.lock = *lock;
                self.lock_scene_changed();
            }
            Update::Agents(agents) => {
                if let Ok(mut trusted) = self.wayland.trusted_executables.write() {
                    *trusted = trusted_executables(&agents.trusted_executables);
                }
                config.agents = *agents;
                self.rescope_context_clients(RevokeReason::User);
            }
            Update::ContextAccess(access) => {
                self.set_context_access(*access);
                self.rescope_context_clients(RevokeReason::User);
            }
            Update::VisualContext(rules) => {
                self.windows.set_rules(&rules);
                if rules.enabled != config.visual_context.enabled {
                    session_accessibility::follow_switch(
                        &self.common.tasks,
                        matches!(self.backend, BackendState::Kms(_)),
                        rules.enabled,
                    );
                }
                config.visual_context = *rules;
            }
            Update::Theme(theme) => {
                config.theme = *theme;
                self.lock_scene_changed();
            }
        }

        self.queue_redraw();
    }

    pub fn run_startup(&self) {
        let compositor = &self.config.current.compositor;
        for entry in config::startup::startup_entries(
            &compositor.session_startup,
            &compositor.startup,
            &compositor.disabled_session_startup,
        ) {
            let Some(program) = entry.argv.first() else {
                continue;
            };
            match self.spawn(&entry.argv) {
                Ok(()) => tracing::info!(command = %entry.argv.join(" "), "startup"),
                Err(err) if err.kind() == io::ErrorKind::NotFound && entry.from_session => {
                    tracing::debug!(program, "{program} is not installed");
                }
                Err(err) => tracing::warn!(%err, program, "failed to spawn"),
            }
        }
    }

    /// `setsid` reparents the child to init, so the compositor never has to reap.
    fn spawn(&self, argv: &[String]) -> io::Result<()> {
        let Some((program, args)) = argv.split_first() else {
            return Ok(());
        };

        let mut command = std::process::Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env_remove(launch_target::VARIABLE);

        // Set per child rather than process-wide, because an inherited
        // `DISPLAY` from a host X session has to be *removed* when we have no
        // X11 support of our own — otherwise every child quietly talks to
        // somebody else's X server.
        match self.xwayland.display_name() {
            Some(display) => command.env("DISPLAY", display),
            None => command.env_remove("DISPLAY"),
        };

        // Safety: `setsid` is async-signal-safe and the only call between fork
        // and exec.
        unsafe {
            command.pre_exec(|| {
                let _ = smithay::reexports::rustix::process::setsid();
                Ok(())
            });
        }

        let child = command.spawn()?;
        tracing::debug!(program, pid = child.id(), "spawned");
        Ok(())
    }
}
