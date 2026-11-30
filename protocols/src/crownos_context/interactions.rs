//! Version 3: what was done through the compositor, and who did it.

use super::{ContextState, InteractionKind, InteractionOrigin};

/// How focus moved and who moved it, for the `interaction` event that comes
/// before the next `focus` event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusCause {
    pub detail: String,
    pub origin: InteractionOrigin,
}

/// Focus moved and the compositor does not know why: a window mapped or
/// closed and focus went to the next one.
impl Default for FocusCause {
    fn default() -> Self {
        Self {
            detail: String::new(),
            origin: InteractionOrigin::Client,
        }
    }
}

impl ContextState {
    /// Sends an interaction to every client of version 3 that may see it.
    /// The clipboard kinds need the text scope as well as metadata.
    pub fn interaction(&self, kind: InteractionKind, detail: &str, origin: InteractionOrigin) {
        let needs_text = matches!(
            kind,
            InteractionKind::ClipboardSet | InteractionKind::ClipboardPasted
        );
        for bound in self.bound.iter().filter(|bound| {
            bound.knows_interactions()
                && match needs_text {
                    true => bound.sees_text(self.paused),
                    false => bound.sees_windows(self.paused),
                }
        }) {
            bound.manager.interaction(kind, detail.to_owned(), origin);
        }
    }

    /// Records why focus moves, for the next [`ContextState::sync`]. The
    /// next sync forgets it, whether or not focus changed.
    pub fn set_focus_cause(&mut self, cause: FocusCause) {
        self.focus_cause = Some(cause);
    }
}
