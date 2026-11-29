//! The outputs behind agent workspaces: one compositor-owned virtual output for
//! each agent, with the size, scale and refresh of the monitor the user was on
//! when the agent started. Nobody sees it until the user watches it from
//! Space Control, so it ticks its own frame clock like `HEADLESS-1`.

use std::time::Duration;

use smithay::output::Output;

use protocols::crownos_virtual_output::VirtualMode;

use crate::{
    backend::virtual_output::{Owner, refresh_interval},
    shell::monitor::Presence,
    state::State,
};

const FALLBACK_WIDTH: i32 = 1920;
const FALLBACK_HEIGHT: i32 = 1200;
const FALLBACK_REFRESH_MHZ: u32 = 60_000;
const SCALE_STEPS: f64 = 120.0;

impl State {
    /// A new hidden output called `name` that looks like the focused monitor.
    pub(crate) fn create_agent_output(&mut self, name: &str) -> Option<Output> {
        let mode = match self.agent_output_mode() {
            Ok(mode) => mode,
            Err(error) => {
                tracing::error!(%error, "invalid agent output mode");
                return None;
            }
        };
        let output = self.add_virtual_head(Owner::Agent, name, mode, Presence::Hidden)?;
        self.pace_compositor_output(
            output.clone(),
            refresh_interval(mode),
            |state, output, now| state.keep_agent_output(output, now),
        );
        Some(output)
    }

    fn agent_output_mode(
        &self,
    ) -> Result<VirtualMode, protocols::crownos_virtual_output::ModeError> {
        let Some(monitor) = self.shell.focused_monitor() else {
            return VirtualMode::new(
                FALLBACK_WIDTH,
                FALLBACK_HEIGHT,
                FALLBACK_REFRESH_MHZ,
                SCALE_STEPS as u32,
            );
        };
        let output = monitor.output();
        let scale = output.current_scale().fractional_scale();
        let logical = monitor.geometry().size.to_f64();
        let refresh = output
            .current_mode()
            .map_or(FALLBACK_REFRESH_MHZ, |mode| mode.refresh.max(1) as u32);
        VirtualMode::new(
            (logical.w * scale).round() as i32,
            (logical.h * scale).round() as i32,
            refresh,
            (scale * SCALE_STEPS).round() as u32,
        )
    }

    /// While the user watches an agent output on a faster monitor, the agent's windows draw
    /// at that monitor's rate.
    pub(crate) fn compositor_output_interval(
        &self,
        output: &Output,
        interval: Duration,
    ) -> Duration {
        self.shell
            .viewer_of(output)
            .and_then(|viewer| viewer.output().current_mode())
            .filter(|mode| mode.refresh > 0)
            .map_or(interval, |mode| {
                Duration::from_nanos(1_000_000_000_000 / mode.refresh as u64).min(interval)
            })
    }
}
