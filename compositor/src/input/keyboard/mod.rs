mod overview_keys;
mod repeat;
pub use crownpositor_input::xkb;

pub use repeat::HeldControl;

use smithay::{
    backend::input::{Event, InputBackend, KeyState, KeyboardKeyEvent},
    input::keyboard::{FilterResult, Keysym, KeysymHandle, keysyms},
    utils::SERIAL_COUNTER,
};

use overview_keys::{closes_overview, is_lock_key, overview_key};

use crate::{
    input::shortcuts::{Action, ModMask},
    state::{State, lock_screen},
};

fn vt_switch_target(handle: &KeysymHandle<'_>) -> Option<i32> {
    handle.modified_syms().iter().find_map(|sym| {
        let raw = sym.raw();
        (keysyms::KEY_XF86Switch_VT_1..=keysyms::KEY_XF86Switch_VT_12)
            .contains(&raw)
            .then(|| (raw - keysyms::KEY_XF86Switch_VT_1 + 1) as i32)
    })
}

/// What a key does while the Alt+Tab strip is up. Read off the unmodified
/// keysyms: Alt is held the whole time, and a keymap may give Alt+Escape a
/// symbol of its own.
fn window_control_key(handle: &KeysymHandle<'_>, shift: bool) -> Action {
    let syms = handle.raw_syms();
    let has = |sym: Keysym| syms.contains(&sym);
    if (has(Keysym::Tab) && shift) || has(Keysym::Left) {
        Action::WindowControlPrevious
    } else if has(Keysym::Tab) || has(Keysym::Right) {
        Action::WindowControlNext
    } else if has(Keysym::Return) || has(Keysym::KP_Enter) {
        Action::WindowControlCommit
    } else if has(Keysym::Escape) {
        Action::WindowControlDismiss
    } else {
        Action::None
    }
}

impl State {
    pub(super) fn on_keyboard_key<I: InputBackend>(&mut self, event: I::KeyboardKeyEvent) {
        let Some(keyboard) = self.wayland.seat.get_keyboard() else {
            return;
        };

        let serial = SERIAL_COUNTER.next_serial();
        let time = Event::time(&event);
        let code = event.key_code();
        let key_state = event.state();

        // A lock screen must not be able to Super+Q out of itself.
        let inhibited = self.shortcuts_inhibited();
        let bypass = inhibited || self.shell.is_locked();
        let mut lock_press = None;

        let action = keyboard.input::<Action, _>(
            self,
            code,
            key_state,
            serial,
            time,
            |state, modifiers, handle| {
                let is_modifier_key = handle.modified_sym().is_modifier_key();
                match key_state {
                    KeyState::Pressed => {
                        if is_modifier_key {
                            state.input.app_keybinds.modifier_pressed(
                                ModMask::from_smithay(modifiers),
                                !bypass,
                                time.millis(),
                            );
                        } else {
                            state
                                .input
                                .app_keybinds
                                .ordinary_key_pressed(handle.raw_code());
                        }

                        /*
                         * Disqualifies the modifier-only chord, so Super+Q does
                         * not also fire the bare-Super binding on release.
                         */
                        state.input.mod_chord_polluted = true;

                        // An open menu owns the keyboard: it was opened
                        // deliberately, and a keystroke reaching the client
                        // behind it would type into a window the user cannot
                        // see. Escape closes it; everything else is swallowed.
                        // if state.shell.menus.open().is_some() {
                        //     state.input.intercepted.insert(handle.raw_code());
                        //     return FilterResult::Intercept(
                        //         if handle.modified_syms().contains(&Keysym::Escape) {
                        //             Action::CloseMenu
                        //         } else {
                        //             Action::None
                        //         },
                        //     );
                        // }

                        // Ctrl+Alt+F<n>, before every inhibitor: we hold the
                        // evdev devices, so the kernel never sees this chord.
                        // It is the escape hatch out of a wedged session and no
                        // client grab may take it away.
                        if let Some(vt) = vt_switch_target(&handle) {
                            state.input.intercepted.insert(handle.raw_code());
                            return FilterResult::Intercept(Action::SwitchVt(vt));
                        }

                        // Volume and brightness keep working over the overview
                        // and the lock screen; only a client that inhibits
                        // shortcuts — a VM, a remote desktop — takes them.
                        if !inhibited
                            && let Some(control @ Action::Control(_)) =
                                state.input.bindings.lookup(modifiers, &handle)
                        {
                            state.input.intercepted.insert(handle.raw_code());
                            return FilterResult::Intercept(control);
                        }

                        // The lock screen takes every other key, and only the
                        // lock screen: no client and no shortcut hears it.
                        if state.shell.lock_screen.is_active() {
                            state.input.intercepted.insert(handle.raw_code());
                            lock_press = Some((
                                lock_screen::key_input(modifiers, &handle),
                                modifiers.caps_lock,
                            ));
                            return FilterResult::Intercept(Action::None);
                        }

                        // An open overview owns the keyboard, but only after
                        // the VT chord above, which nothing may take away.
                        if state.overview_is_open() {
                            let keysyms = handle.modified_syms();
                            if is_lock_key(&keysyms) {
                                return FilterResult::Forward;
                            }
                            state.input.intercepted.insert(handle.raw_code());
                            return FilterResult::Intercept(overview_key(
                                closes_overview(&keysyms),
                                (!bypass)
                                    .then(|| state.input.bindings.lookup(modifiers, &handle))
                                    .flatten(),
                            ));
                        }

                        // The Alt+Tab strip owns the keyboard the same way, and
                        // reads the keys that steer it.
                        if state.window_control_is_open() {
                            if is_lock_key(&handle.modified_syms()) {
                                return FilterResult::Forward;
                            }
                            state.input.intercepted.insert(handle.raw_code());
                            return FilterResult::Intercept(window_control_key(
                                &handle,
                                modifiers.shift,
                            ));
                        }

                        // A watched agent workspace takes the keyboard too: the
                        // shortcuts still work, Escape leaves it, and no client
                        // hears a key. The focused window is out of view behind
                        // it, so its shortcut inhibitor does not apply.
                        if !state.shell.is_locked() && state.focused_agent_view().is_some() {
                            state.input.intercepted.insert(handle.raw_code());
                            if handle.modified_syms().contains(&Keysym::Escape) {
                                return FilterResult::Intercept(Action::LeaveAgentWorkspace);
                            }
                            return FilterResult::Intercept(
                                state
                                    .input
                                    .bindings
                                    .lookup(modifiers, &handle)
                                    .unwrap_or(Action::None),
                            );
                        }

                        if bypass {
                            return FilterResult::Forward;
                        }

                        match state.input.bindings.lookup(modifiers, &handle) {
                            Some(Action::AndroidBack)
                                if state.android_window_with_keyboard().is_none() =>
                            {
                                FilterResult::Forward
                            }
                            Some(action) => {
                                state.input.intercepted.insert(handle.raw_code());
                                FilterResult::Intercept(action)
                            }
                            None if state.input.app_keybinds.press(
                                modifiers,
                                &handle,
                                time.millis(),
                            ) =>
                            {
                                state.input.intercepted.insert(handle.raw_code());
                                FilterResult::Intercept(Action::None)
                            }
                            None => FilterResult::Forward,
                        }
                    }
                    KeyState::Released => {
                        let app_keybinds = &mut state.input.app_keybinds;
                        app_keybinds.release(handle.raw_code(), time.millis());
                        if is_modifier_key {
                            app_keybinds.modifier_released(time.millis());
                        } else {
                            app_keybinds.ordinary_key_released(handle.raw_code());
                        }
                        // Caps Lock latches on its press, so the lock screen
                        // learns of it on the release.
                        if state.shell.lock_screen.is_active() {
                            lock_press = Some((None, modifiers.caps_lock));
                        }
                        // Swallow the release of an intercepted press, or the
                        // client sees a release with no matching press.
                        if state.input.intercepted.remove(&handle.raw_code()) {
                            FilterResult::Intercept(Action::None)
                        } else {
                            FilterResult::Forward
                        }
                    }
                }
            },
        );

        if let Some((input, caps_lock)) = lock_press {
            self.on_lock_key(input, caps_lock);
            return;
        }

        if key_state == KeyState::Released && !self.alt_held() {
            self.end_scroll_pinch(time);
        }

        // Letting go of the chord that raised the strip picks the selection.
        let held = keyboard.modifier_state();
        if key_state == KeyState::Released
            && !(held.alt || held.logo || held.ctrl)
            && self.window_control_is_open()
        {
            self.handle_action(Action::WindowControlCommit);
        }

        // Dispatch after `keyboard.input` returns, not inside the filter:
        // `handle_action` calls back into this same `KeyboardHandle`.
        if !bypass {
            self.update_mod_chord();
            if let Some(action) = self.take_mod_chord_action() {
                self.handle_action(action);
                return;
            }
        }

        match (key_state, &action) {
            (KeyState::Pressed, Some(Action::Control(control))) => {
                self.hold_control(code, *control);
            }
            (KeyState::Released, _) => self.release_control_key(code),
            _ => {}
        }

        if let Some(action) = action {
            self.handle_action(action);
        }
    }

    /// Tracks a held modifier-only chord across its press and release edges.
    fn update_mod_chord(&mut self) {
        let Some(keyboard) = self.wayland.seat.get_keyboard() else {
            return;
        };
        let mask = ModMask::from_smithay(&keyboard.modifier_state());

        if mask.is_empty() {
            return;
        }

        // A new or extended modifier combination re-arms the chord.
        if self.input.mod_chord_armed != Some(mask) {
            self.input.mod_chord_armed = Some(mask);
            self.input.mod_chord_polluted = false;
        }
    }

    /// Fires on the release edge, and only if nothing else was pressed while the
    /// modifier was held.
    fn take_mod_chord_action(&mut self) -> Option<Action> {
        let keyboard = self.wayland.seat.get_keyboard()?;
        if !ModMask::from_smithay(&keyboard.modifier_state()).is_empty() {
            return None;
        }

        let armed = self.input.mod_chord_armed.take()?;
        let polluted = std::mem::take(&mut self.input.mod_chord_polluted);
        if polluted {
            return None;
        }

        self.input.bindings.lookup_mod_only(armed)
    }
}
