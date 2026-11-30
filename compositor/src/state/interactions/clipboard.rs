//! Selection metadata for the context clients: which selection changed, the
//! window of its source and the mime types it offers. Never the content.

use protocols::crownos_context::{InteractionKind, SelectionChange, SelectionFlags, SelectionKind};
use smithay::wayland::selection::SelectionTarget;

use crate::{
    handlers::seat::KeyboardFocusTarget,
    state::State,
    utils::{
        id::WindowId,
        mime_class::{mime_class, offers_secret_hint},
    },
};

impl State {
    /// A client set the clipboard or the primary selection. A data device
    /// client can do that only while it has keyboard focus, so the focused
    /// window is the window of the source.
    pub fn report_selection(&self, target: SelectionTarget, mime_types: &[String]) {
        if !self.wayland.context_state.is_bound() {
            return;
        }
        let secret = offers_secret_hint(mime_types);
        let kind = match target {
            SelectionTarget::Clipboard => SelectionKind::Clipboard,
            SelectionTarget::Primary => SelectionKind::Primary,
        };
        let window = match self.shell.keyboard_focus() {
            Some(KeyboardFocusTarget::Window(_) | KeyboardFocusTarget::Popup(_)) => {
                self.shell.focused_window_id().map(WindowId::raw)
            }
            Some(KeyboardFocusTarget::LayerShell(_) | KeyboardFocusTarget::LockScreen(_))
            | None => None,
        };
        let flags = if secret {
            SelectionFlags::Secret
        } else {
            SelectionFlags::empty()
        };
        self.wayland.context_state.selection(&SelectionChange {
            kind,
            window,
            mime_types: mime_types.join(","),
            size_hint: 0,
            flags,
        });
        if kind == SelectionKind::Clipboard {
            let class = if secret { "" } else { mime_class(mime_types) };
            self.send_interaction(
                InteractionKind::ClipboardSet,
                class,
                self.last_input_origin(),
            );
        }
    }
}
