//! The output behind `WORKSPACE=headless`: a compositor-owned virtual
//! output nobody can see or reach, ticking its own frame clock so the windows
//! on it keep drawing at full rate. Created on first use, and taken down once
//! it has stayed empty for a while. Agents with a workspace of their own use
//! [`super::agent_output`] instead.

use std::time::{Duration, Instant};

use calloop::{
    Dispatcher, LoopHandle, RegistrationToken,
    timer::{TimeoutAction, Timer},
};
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

/// Frames in a row on which nothing may change before the clock slows down. A
/// commit of a client that draws on every frame comes within one of them.
const QUIET_FRAMES: u32 = 4;
/// Between the frames of an output on which nothing changes. It still ticks,
/// for what changes without a commit.
const QUIET_INTERVAL: Duration = Duration::from_secs(1);

/// When the next frame of a compositor-owned output is: at its refresh rate
/// while its windows draw, and seldom while they are still.
#[derive(Debug, Default)]
struct Cadence {
    quiet_frames: u32,
    /// The timer is set to the time of a quiet frame.
    waits_long: bool,
}

impl Cadence {
    /// The timer fired. Calloop holds it until `tick`, so nothing that
    /// happens in between may set it.
    fn fire(&mut self) {
        self.waits_long = false;
    }

    /// Counts a frame and returns the time to the next one.
    fn tick(&mut self, interval: Duration) -> Duration {
        self.quiet_frames = self.quiet_frames.saturating_add(1);
        self.waits_long = self.quiet_frames >= QUIET_FRAMES;
        if self.waits_long {
            QUIET_INTERVAL.max(interval)
        } else {
            interval
        }
    }

    /// Something changed. Returns whether the timer has to be set to an
    /// earlier time.
    fn wake(&mut self) -> bool {
        self.quiet_frames = 0;
        std::mem::take(&mut self.waits_long)
    }
}

/// The timer behind the frames of a compositor-owned output.
pub(super) struct FrameClock {
    timer: Dispatcher<'static, Timer, State>,
    token: RegistrationToken,
    cadence: Cadence,
    interval: Duration,
    last_frame: Instant,
}

impl FrameClock {
    fn tick(&mut self, interval: Duration) -> Duration {
        self.interval = interval;
        self.last_frame = Instant::now();
        self.cadence.tick(interval)
    }

    fn wake(&mut self, handle: &LoopHandle<'static, State>) {
        if !self.cadence.wake() {
            return;
        }
        self.timer
            .as_source_mut()
            .set_deadline((self.last_frame + self.interval).max(Instant::now()));
        if let Err(error) = handle.update(&self.token) {
            tracing::warn!(%error, "cannot bring a frame clock back to full rate");
        }
    }
}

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
        let paced = output.clone();
        let timer = Dispatcher::new(
            Timer::from_duration(interval),
            move |deadline, _, state: &mut State| {
                for clock in state.virtual_outputs.clocks_mut(Some(&output)) {
                    clock.cadence.fire();
                }
                if state.shell.monitor(&output).is_none() {
                    return TimeoutAction::Drop;
                }
                if !keep(state, &output, deadline) {
                    state.remove_compositor_output(&output);
                    return TimeoutAction::Drop;
                }
                state.virtual_outputs.request_frame(&output);
                let interval = state.compositor_output_interval(&output, interval);
                let next = state
                    .virtual_outputs
                    .clocks_mut(Some(&output))
                    .next()
                    .map_or(interval, |clock| clock.tick(interval));
                TimeoutAction::ToDuration(next)
            },
        );
        match self
            .common
            .event_loop_handle
            .register_dispatcher(timer.clone())
        {
            Ok(token) => self.virtual_outputs.set_clock(
                &paced,
                FrameClock {
                    timer,
                    token,
                    cadence: Cadence::default(),
                    interval,
                    last_frame: Instant::now(),
                },
            ),
            Err(error) => {
                tracing::warn!(%error, output = name, "the output has no frame clock");
            }
        }
    }

    /// Brings the frame clock of `output`, or of every compositor-owned
    /// output, back to its full rate, as something there changed.
    pub(crate) fn wake_compositor_outputs(&mut self, output: Option<&Output>) {
        let handle = &self.common.event_loop_handle;
        for clock in self.virtual_outputs.clocks_mut(output) {
            clock.wake(handle);
        }
    }

    pub(crate) fn is_output_empty(&self, output: &Output) -> bool {
        self.shell
            .monitor(output)
            .is_none_or(|monitor| monitor.workspaces().iter().all(Workspace::is_empty))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Duration = Duration::from_millis(16);

    fn still_cadence() -> Cadence {
        let mut cadence = Cadence::default();
        for _ in 0..QUIET_FRAMES {
            cadence.tick(FRAME);
        }
        cadence
    }

    #[test]
    fn a_still_output_ticks_seldom() {
        let mut cadence = Cadence::default();
        let frames = (0..100).filter(|_| cadence.tick(FRAME) == FRAME).count();
        assert!(
            frames < QUIET_FRAMES as usize,
            "{frames} frames for nothing"
        );
    }

    #[test]
    fn a_window_that_draws_every_frame_keeps_the_full_rate() {
        let mut cadence = Cadence::default();
        for _ in 0..100 {
            assert_eq!(cadence.tick(FRAME), FRAME);
            assert!(!cadence.wake(), "the next frame is already due in time");
        }
    }

    #[test]
    fn a_change_brings_the_full_rate_back_at_once() {
        let mut cadence = still_cadence();
        assert!(cadence.wake());
        assert_eq!(cadence.tick(FRAME), FRAME);
    }

    #[test]
    fn a_change_while_the_timer_fires_leaves_the_timer_alone() {
        let mut cadence = still_cadence();
        cadence.fire();
        assert!(!cadence.wake());
        assert_eq!(cadence.tick(FRAME), FRAME);
    }
}
