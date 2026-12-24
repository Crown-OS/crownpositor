//! `xdg_popup.grab`: a menu closes when the user presses outside of its
//! client, or when the keyboard goes to another client.
//!
//! No seat grab is taken. A client that has a menu open hears every press on
//! its own surfaces and closes the menu itself; what it cannot hear is a press
//! on the desktop, on a window frame or on another client.

use smithay::{
    backend::input::ButtonState,
    reexports::wayland_server::Resource,
    wayland::{seat::WaylandFocus, shell::xdg::PopupSurface},
};

use crate::{handlers::seat::KeyboardFocusTarget, state::State};

#[derive(Debug, Default)]
pub struct PopupGrabs {
    /// The popups that asked for a grab, the topmost last.
    popups: Vec<PopupSurface>,
    /// The button that closed them, until it comes up.
    closing_button: Option<u32>,
}

impl PopupGrabs {
    pub fn push(&mut self, popup: PopupSurface) {
        self.popups.retain(PopupSurface::alive);
        self.popups.push(popup);
    }

    pub fn is_open(&self) -> bool {
        self.popups.iter().any(PopupSurface::alive)
    }

    /// The protocol wants the topmost popup dismissed first. Returns whether
    /// there was one to dismiss.
    fn dismiss_unless(&mut self, keeps: impl Fn(&PopupSurface) -> bool) -> bool {
        let mut dismissed = false;
        while let Some(popup) = self.popups.pop_if(|popup| !popup.alive() || !keeps(popup)) {
            if popup.alive() {
                popup.send_popup_done();
                dismissed = true;
            }
        }
        dismissed
    }
}

impl State {
    /// Whether a press closed a menu, or this is the release of such a press.
    /// The click is spent on that: no client hears it.
    pub(super) fn popup_grab_takes(&mut self, button: u32, state: ButtonState) -> bool {
        let closes = state == ButtonState::Pressed && self.dismiss_popups_on_press();
        let closing = &mut self.input.popup_grabs.closing_button;
        if closes {
            *closing = Some(button);
            return true;
        }
        let was_closing = closing.take_if(|closing| *closing == button).is_some();
        was_closing && state == ButtonState::Released
    }

    fn dismiss_popups_on_press(&mut self) -> bool {
        if !self.input.popup_grabs.is_open() || self.mode_owns_input() {
            return false;
        }
        let pressed = self
            .shell
            .pointer_focus_under(self.input.pointer_location)
            .and_then(|(target, _)| target.surface().map(Resource::id));
        self.input.popup_grabs.dismiss_unless(|popup| {
            pressed
                .as_ref()
                .is_some_and(|pressed| popup.wl_surface().id().same_client_as(pressed))
        })
    }

    /// A menu whose client never had the keyboard, such as one of a panel, stays.
    pub(crate) fn dismiss_popups_on_focus(
        &mut self,
        old: Option<&KeyboardFocusTarget>,
        new: Option<&KeyboardFocusTarget>,
    ) {
        self.input.popup_grabs.dismiss_unless(|popup| {
            let id = popup.wl_surface().id();
            let is_client = |focus: &KeyboardFocusTarget| focus.same_client_as(&id);
            new.is_some_and(is_client) || !old.is_some_and(is_client)
        });
    }

    pub(crate) fn dismiss_every_popup(&mut self) {
        self.input.popup_grabs.dismiss_unless(|_| false);
    }
}
