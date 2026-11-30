//! The launcher counts as opened when its surface takes the keyboard.

use protocols::crownos_context::InteractionKind;

use crate::{handlers::seat::KeyboardFocusTarget, state::State};

/// The layer-shell namespace of crownlauncher.
const LAUNCHER_NAMESPACE: &str = "crownlauncher";

impl State {
    /// Called with each new keyboard focus.
    pub(crate) fn report_keyboard_focus(&self, target: Option<&KeyboardFocusTarget>) {
        let to_launcher = matches!(
            target,
            Some(KeyboardFocusTarget::LayerShell(layer)) if layer.namespace() == LAUNCHER_NAMESPACE
        );
        if to_launcher {
            self.send_interaction(
                InteractionKind::LauncherOpened,
                "",
                self.last_input_origin(),
            );
        }
    }
}
