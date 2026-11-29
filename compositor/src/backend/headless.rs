//! The output behind `WORKSPACE=headless`: a compositor-owned virtual
//! output nobody can see or reach, ticking its own frame clock so the windows
//! on it keep drawing at full rate. Created on first use, and taken down once
//! it has stayed empty for a while. Agents with a workspace of their own use
//! [`super::agent_output`] instead.

use std::time::{Duration, Instant};

use calloop::timer::{TimeoutAction, Timer};
use smithay::output::Output;

use protocols::crownos_virtual_output::VirtualMode;

use crate::{
    backend::virtual_output::{Owner, refresh_interval},
    shell::{Location, monitor::Presence, workspace::Workspace},
    state::State,
};

/// Outside the `VIRTUAL-` namespace, so no client can take the name first.
pub const NAME: &str = "HEADLESS-1";
const WIDTH: i32 = 3840;
const HEIGHT: i32 = 2160;
const REFRESH_MHZ: u32 = 60_000;
const SCALE_120: u32 = 120;
/// Long enough to survive an app restarting, so its layer clients are not
/// torn down and rebuilt in between.
pub const LINGER: Duration = Duration::from_secs(10);

impl State {
    /// Where a headless window maps, bringing the output up if it is not.
    pub fn headless_location(&mut self) -> Option<Location> {
        let output = match self.virtual_outputs.compositor_owned() {
            Some(output) => output.clone(),
            None => self.create_headless_output()?,
        };
        let monitor = self.shell.monitor(&output)?;
        Some(Location {
            output: monitor.id(),
            workspace: monitor.active().id(),
        })
    }

    fn create_headless_output(&mut self) -> Option<Output> {
        let mode = match VirtualMode::new(WIDTH, HEIGHT, REFRESH_MHZ, SCALE_120) {
            Ok(mode) => mode,
            Err(error) => {
                tracing::error!(%error, "invalid headless mode");
                return None;
            }
        };
        let output = self.add_virtual_head(Owner::Compositor, NAME, mode, Presence::Hidden)?;
        let mut empty_since: Option<Instant> = None;
        self.pace_compositor_output(
            output.clone(),
            refresh_interval(mode),
            move |state, output, deadline| {
                if !state.is_output_empty(output) {
                    empty_since = None;
                    return true;
                }
                deadline.duration_since(*empty_since.get_or_insert(deadline)) < LINGER
            },
        );
        Some(output)
    }

    /// Ticks the frame clock of a compositor-owned output each `interval` while `keep` says
    /// so, and then removes the output.
    pub(super) fn pace_compositor_output(
        &mut self,
        output: Output,
        interval: Duration,
        mut keep: impl FnMut(&mut State, &Output, Instant) -> bool + 'static,
    ) {
        let name = output.name();
        let paced = self.common.event_loop_handle.insert_source(
            Timer::from_duration(interval),
            move |deadline, _, state| {
                if state.shell.monitor(&output).is_none() {
                    return TimeoutAction::Drop;
                }
                if !keep(state, &output, deadline) {
                    state.remove_compositor_output(&output);
                    return TimeoutAction::Drop;
                }
                state.virtual_outputs.request_frame(&output);
                TimeoutAction::ToDuration(state.compositor_output_interval(&output, interval))
            },
        );
        if let Err(error) = paced {
            tracing::warn!(%error, output = name, "the output has no frame clock");
        }
    }

    pub(crate) fn is_output_empty(&self, output: &Output) -> bool {
        self.shell
            .monitor(output)
            .is_none_or(|monitor| monitor.workspaces().iter().all(Workspace::is_empty))
    }
}
