//! The frame callbacks of captured windows. Off screen nothing else answers
//! them, and a client that waits for one draws nothing more to capture. On
//! screen the output answers them: a second answer from the capture would make
//! the client draw faster than anything shows it.

use std::time::Duration;

use smithay::{
    desktop::{Window, utils::surface_primary_scanout_output},
    output::Output,
};

use crate::{
    backend::{
        capture::source::{Placement, View},
        virtual_output::VirtualOutputs,
    },
    state::BackendState,
};

pub struct FrameCallbacks {
    output: Output,
    windows: Vec<Window>,
    /// The output ticks for all windows on screen and records none of them.
    output_answers_all: bool,
    /// The output answers what it recorded as shown on it.
    output_answers_shown: bool,
}

impl FrameCallbacks {
    /// `None` for an output, which is captured as it is.
    pub fn of(
        placement: &Placement<'_>,
        backend: &BackendState,
        virtual_outputs: &VirtualOutputs,
    ) -> Option<Self> {
        let windows = match placement.view {
            View::Output => return None,
            View::Window(tile) => vec![tile.window().clone()],
            View::Workspace(workspace) => workspace
                .tiles()
                .iter()
                .map(|tile| tile.window().clone())
                .collect(),
        };
        let output = placement.output();
        Some(Self {
            output: output.clone(),
            windows,
            output_answers_all: placement.on_screen && virtual_outputs.has_clock(output),
            output_answers_shown: backend.is_presenting(output),
        })
    }

    /// `elapsed` is on the clock of every other frame callback, the time since
    /// the compositor started.
    pub fn send(&self, elapsed: Duration) {
        for window in &self.windows {
            window.send_frame(&self.output, elapsed, None, |surface, states| {
                let answered = self.output_answers_all
                    || self.output_answers_shown
                        && surface_primary_scanout_output(surface, states).as_ref()
                            == Some(&self.output);
                (!answered).then(|| self.output.clone())
            });
        }
    }
}
