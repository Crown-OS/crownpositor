//! Stepping the springs, once per frame.
//!
//! The springs step in the render path, not in the event loop: the loop also
//! wakes on input, and a 1000 Hz mouse would step them a thousand times for
//! each frame on the screen.
//!
//! On a backend with a frame clock for each output, a physical monitor's
//! springs step only on that monitor's own frames. If a 60 Hz monitor stepped
//! the springs of a 144 Hz monitor, the 144 Hz monitor would show motion at
//! the 60 Hz presentation times and judder. Virtual outputs use their own requests or timer ticks.

use std::time::Duration;

use smithay::output::Output;

use crate::shell::{Monitor, OutputId, Shell, morph::Choreography};

impl Shell {
    /// Use a nested backend's explicit delta when supplied. Physical and
    /// virtual monitors otherwise follow their own presentation targets.
    pub fn advance_output_animations(
        &mut self,
        output: &Output,
        target: Duration,
        delta: Option<f32>,
    ) {
        let Some(monitor) = self
            .monitors
            .iter_mut()
            .find(|monitor| monitor.output() == output)
        else {
            return;
        };
        let id = monitor.id();
        let elapsed = delta.unwrap_or_else(|| monitor.tick_animation_clock(target));
        let dt = monitor.motion_step(elapsed);
        let previews_snap = self
            .snap_previews
            .get()
            .is_some_and(|preview| preview.output() == id);
        if previews_snap {
            self.snap_previews.step(dt);
        }
        step_monitor(monitor, dt, &self.choreography);
        let monitor_moves = monitor.is_animating();
        monitor.note_motion(monitor_moves || previews_snap && self.snap_previews.is_animating());
        if !monitor_moves {
            monitor.settle_animations();
        }
        self.relayout_window_controls(|owner| owner == id);
        let mut animations = std::mem::take(&mut self.surface_animations);
        animations.advance_matching(target, |surface| {
            self.animation_output(surface) == Some(output)
        });
        self.surface_animations = animations;
    }

    fn animation_output(
        &self,
        surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    ) -> Option<&Output> {
        self.output_for_surface(surface)
            .or_else(|| self.focused_output())
    }

    pub fn is_animating_on(&self, output: &Output) -> bool {
        self.lock_screen.is_animating(std::time::Instant::now())
            || self.monitor(output).is_some_and(|monitor| {
                monitor.is_animating()
                    || self.snap_previews.get().is_some_and(|preview| {
                        preview.output() == monitor.id() && self.snap_previews.is_animating()
                    })
            })
            || self
                .surface_animations
                .any_matching(|surface| self.animation_output(surface) == Some(output))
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
