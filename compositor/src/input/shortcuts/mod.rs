//! Shortcuts: what the user pressed, and what the compositor does about it.

pub use crownpositor_input::shortcuts::action;
pub mod app_keybinds;
pub use crownpositor_input::shortcuts::bindings;
pub use crownpositor_input::shortcuts::chord;
pub use crownpositor_input::shortcuts::gestures;
pub use crownpositor_input::shortcuts::modifier_tap;

#[allow(unused_imports)]
pub use action::{Action, Direction, WorkspaceRef};
pub use app_keybinds::AppKeybinds;
pub use bindings::Bindings;
#[allow(unused_imports)]
pub use chord::{Chord, ModMask};
pub use gestures::GestureBindings;
pub use modifier_tap::ModifierTap;
