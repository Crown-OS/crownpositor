//! What the pointer holds while the overview lays itself out again. A window
//! that closes renumbers the grid, so the hold is kept by identity.

use spacecontrol::interaction::Target;

use super::SpaceControl;
use crate::utils::id::{WindowId, WorkspaceId};

pub(super) enum Held {
    Window(WindowId),
    Workspace(WorkspaceId),
    Close(WorkspaceId),
}

impl SpaceControl {
    pub(super) fn held(&self) -> Option<Held> {
        match self.input.pressed()? {
            Target::Window(index) => self.window(index).map(Held::Window),
            Target::Workspace(index) => self.workspace_id(index).map(Held::Workspace),
            Target::Close(index) => self.workspace_id(index).map(Held::Close),
            Target::NewWorkspace => None,
        }
    }

    /// Points the press at the new index of what it holds, or ends it when
    /// that is gone from the overview.
    pub(super) fn keep_holding(&mut self, held: Held) {
        let workspace_index = |id| {
            self.pages
                .iter()
                .position(|page| page.workspace == Some(id))
        };
        let target = match held {
            Held::Window(id) => self
                .pages
                .get(self.active)
                .and_then(|page| page.windows.iter().position(|window| *window == id))
                .map(Target::Window),
            Held::Workspace(id) => workspace_index(id).map(Target::Workspace),
            Held::Close(id) => workspace_index(id).map(Target::Close),
        };
        self.input.relocate_press(target);
    }
}
