//! Touchpad gestures, resolving to the same [`Action`]s the keyboard produces.

use std::collections::HashMap;

use crate::{
    gestures::{Fingers, SwipeGesture},
    shortcuts::action::{Action, WorkspaceRef},
};

#[derive(Debug, Default)]
pub struct GestureBindings {
    map: HashMap<SwipeGesture, Action>,
}

impl GestureBindings {
    pub fn defaults() -> Self {
        Self {
            map: [
                (
                    SwipeGesture::LeftToRight(Fingers::Three),
                    Action::Workspace(WorkspaceRef::Relative(-1)),
                ),
                (
                    SwipeGesture::RightToLeft(Fingers::Three),
                    Action::Workspace(WorkspaceRef::Relative(1)),
                ),
                (
                    SwipeGesture::BottomToTop(Fingers::Three),
                    Action::OpenWorkspaceView,
                ),
                (
                    SwipeGesture::TopToBottom(Fingers::Three),
                    Action::CloseWorkspaceView,
                ),
            ]
            .into(),
        }
    }

    pub fn lookup(&self, gesture: SwipeGesture) -> Option<Action> {
        self.map.get(&gesture).cloned()
    }
}
