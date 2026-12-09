//! Stepping the springs, once per frame.
//!
//! The springs step in the render path, not in the event loop: the loop also
//! wakes on input, and a 1000 Hz mouse would step them a thousand times for
//! each frame on the screen.
//!
//! On a backend with a frame clock for each output, a physical monitor's
//! springs step only on that monitor's own frames. If a 60 Hz monitor stepped
//! the springs of a 144 Hz monitor, the 144 Hz monitor would show motion at
//! the 60 Hz presentation times and judder. A virtual output has no frame
//! clock of its own, so each output that renders steps its springs.

use std::time::Duration;

use smithay::output::Output;

use crate::shell::{Monitor, OutputId, Shell, morph::Choreography, output_kind::OutputKind};

impl Shell {
    /// Steps every spring by `dt`, for a backend that has one frame clock for
    /// all its outputs.
    pub fn advance_animations(&mut self, dt: f32) {
        self.snap_previews.step(dt);
        for monitor in &mut self.monitors {
            step_monitor(monitor, dt, &self.choreography);
        }
        self.relayout_window_controls(|_| true);
    }

    /// Steps the springs that are not on one monitor by `dt`.
    pub fn advance_shared_animations(&mut self, dt: f32) {
        self.snap_previews.step(dt);
    }

    /// Steps the springs that a frame of `output` shows to `target`, the
    /// frame's presentation time: the springs of `output`'s own monitor and
    /// of each virtual output. A monitor that stops moving lands on exact
    /// integers.
    pub fn advance_output_animations(&mut self, output: &Output, target: Duration) {
        let mut stepped = Vec::new();
        for monitor in &mut self.monitors {
            if !steps_with(monitor, output) {
                continue;
            }
            let dt = monitor.tick_animation_clock(target);
            step_monitor(monitor, dt, &self.choreography);
            if !monitor.is_animating() {
                monitor.settle_animations();
            }
            stepped.push(monitor.id());
        }
        self.relayout_window_controls(|id| stepped.contains(&id));
    }

    /// Whether a spring anywhere is moving. Stops at the first one, because
    /// this is asked once per frame to decide whether to schedule another.
    pub fn is_animating(&self) -> bool {
        self.shared_animations_move() || self.monitors.iter().any(Monitor::is_animating)
    }

    /// Whether a spring that a frame of `output` steps is moving, so that
    /// `output` has to render another frame.
    pub fn is_animating_on(&self, output: &Output) -> bool {
        self.shared_animations_move()
            || self
                .monitors
                .iter()
                .any(|monitor| steps_with(monitor, output) && monitor.is_animating())
    }

    /// Lands every spring on exact integers once motion stops.
    pub fn settle_animations(&mut self) {
        for monitor in &mut self.monitors {
            monitor.settle_animations();
        }
    }

    fn shared_animations_move(&self) -> bool {
        self.lock_screen.is_animating(std::time::Instant::now())
            || self.snap_previews.is_animating()
            || self.surface_animations.is_animating()
    }

    fn relayout_window_controls(&mut self, included: impl Fn(OutputId) -> bool) {
        let stacks: Vec<OutputId> = self
            .monitors
            .iter()
            .filter(|monitor| monitor.window_control().is_visible() && included(monitor.id()))
            .map(Monitor::id)
            .collect();
        for owner in stacks {
            self.with_window_control(owner, |control, monitor, windows| {
                control.relayout(monitor, windows);
            });
        }
    }
}

impl Monitor {
    pub fn is_animating(&self) -> bool {
        self.is_switching()
            || self.agent_overlays_animate()
            || self.spacecontrol().is_active()
            || self.window_control().is_active()
            || self.workspaces().iter().any(|workspace| {
                !workspace.closing().is_empty()
                    || workspace.tiles().iter().any(|tile| {
                        tile.morph().is_some()
                            || !tile.anim().at_rest()
                            || tile.resize_blur().is_animating()
                    })
            })
    }

    fn settle_animations(&mut self) {
        self.switch_mut().settle();
        self.spacecontrol_mut().settle();
        self.window_control_mut().settle();
        for workspace in self.workspaces_mut() {
            for tile in workspace.tiles_mut() {
                tile.anim_mut().settle();
            }
        }
    }
}

/// Whether a frame of `output` steps the springs of `monitor`.
fn steps_with(monitor: &Monitor, output: &Output) -> bool {
    monitor.output() == output || monitor.config().kind == OutputKind::Virtual
}

fn step_monitor(monitor: &mut Monitor, dt: f32, choreography: &Choreography) {
    monitor.switch_mut().step(dt);
    monitor.spacecontrol_mut().step(dt);
    if monitor.spacecontrol().is_visible() && monitor.spacecontrol().is_stale(monitor) {
        monitor.with_spacecontrol(|space, monitor| space.resolve(monitor));
    }
    monitor.window_control_mut().step(dt);
    monitor.step_agent_overlays(dt);
    for workspace in monitor.workspaces_mut() {
        for tile in workspace.tiles_mut() {
            tile.anim_mut().step(dt);
            tile.step_resize_blur(dt);
            tile.step_morph(dt, choreography);
        }
        workspace
            .closing_mut()
            .retain_mut(|closing| closing.step(dt, choreography));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use spacecontrol::animations::spring::Clock;

    #[test]
    fn a_monitor_clock_steps_by_its_own_refresh_interval() {
        let sixty_hertz = Duration::from_nanos(16_666_667);
        let fast = Duration::from_nanos(6_944_444);
        let mut slow_monitor = Clock::new();
        let mut fast_monitor = Clock::new();
        slow_monitor.tick_to(Duration::ZERO);
        fast_monitor.tick_to(Duration::ZERO);

        slow_monitor.tick_to(sixty_hertz);
        let fast_step = fast_monitor.tick_to(fast);

        assert!((fast_step - fast.as_secs_f32()).abs() < 1e-6);
    }
}
