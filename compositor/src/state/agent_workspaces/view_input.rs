//! The user's pointer and keys on a monitor that shows an agent workspace.
//! Only the Takeover button answers the pointer; keys go to the compositor's
//! shortcuts, and Escape takes the monitor back.

use smithay::utils::{Logical, Point, Rectangle};

use spacecontrol::scene;

use super::PressedTile;
use crate::{
    input::decoration::LEFT_BUTTON,
    rendering::{overview::resume_button, takeover_button::button_size},
    shell::agent_view::ViewPhase,
    state::State,
    utils::id::OutputId,
};

impl State {
    /// The monitor under `at` that shows an agent workspace, and `at` in its own space. A
    /// locked session shows the lock there instead.
    fn watching_monitor_at(
        &self,
        at: Point<f64, Logical>,
    ) -> Option<(OutputId, Point<f64, Logical>)> {
        if self.shell.is_locked() {
            return None;
        }
        let monitor = self.shell.monitor_at(at)?;
        let view = monitor.agent_view()?;
        (view.phase() == ViewPhase::Watching && !monitor.spacecontrol().is_visible())
            .then(|| (monitor.id(), at - monitor.geometry().loc.to_f64()))
    }

    /// The focused monitor, when it shows an agent workspace.
    pub fn focused_agent_view(&self) -> Option<OutputId> {
        let monitor = self.shell.focused_monitor()?;
        monitor
            .watched_agent_output()
            .filter(|_| !monitor.spacecontrol().is_visible())
            .map(|_| monitor.id())
    }

    fn takeover_button_rect(&mut self, viewer: OutputId) -> Option<Rectangle<f64, Logical>> {
        let size = button_size(&mut self.text);
        let output = self.shell.monitor_by_id(viewer)?.geometry().size.to_f64();
        let origin = output.downscale(2.0).to_point() - size.downscale(2.0).to_point();
        Some(Rectangle::new(origin, size))
    }

    /// Returns whether the motion was over a watched agent workspace, so no client hears it.
    /// A view that the pointer is not over has no hovered or pressed Takeover button.
    pub fn agent_view_motion(&mut self, at: Point<f64, Logical>) -> bool {
        let watched = self.watching_monitor_at(at);
        let hovered_viewer = watched.and_then(|(viewer, local)| {
            self.takeover_button_rect(viewer)
                .is_some_and(|rect| rect.contains(local))
                .then_some(viewer)
        });
        let mut changed = false;
        for monitor in self.shell.monitors_mut() {
            let viewer = monitor.id();
            let Some(view) = monitor.agent_view_mut() else {
                continue;
            };
            let hovered = hovered_viewer == Some(viewer);
            let pressed = view.button_pressed && hovered;
            if view.button_hovered != hovered || view.button_pressed != pressed {
                view.button_hovered = hovered;
                view.button_pressed = pressed;
                changed = true;
            }
        }
        if changed {
            self.queue_redraw();
        }
        watched.is_some()
    }

    /// A press over a watched agent workspace: no client hears it, nor its release. The
    /// primary button arms the Takeover button. Returns whether the press was there.
    pub fn agent_view_press(&mut self, at: Point<f64, Logical>, button: u32) -> bool {
        let Some((viewer, local)) = self.watching_monitor_at(at) else {
            return false;
        };
        if !self.agent_workspaces.view_buttons_down.contains(&button) {
            self.agent_workspaces.view_buttons_down.push(button);
        }
        if button != LEFT_BUTTON {
            return true;
        }
        let over = self
            .takeover_button_rect(viewer)
            .is_some_and(|rect| rect.contains(local));
        if let Some(view) = self
            .shell
            .monitor_by_id_mut(viewer)
            .and_then(|monitor| monitor.agent_view_mut())
        {
            view.button_pressed = over;
            self.queue_redraw();
        }
        true
    }

    /// The release of a press that a watched agent workspace took, wherever the pointer is
    /// now. A release of the primary button on the pressed Takeover button takes the
    /// workspace over. Returns whether the press was taken.
    pub fn agent_view_release(&mut self, at: Point<f64, Logical>, button: u32) -> bool {
        let down = &mut self.agent_workspaces.view_buttons_down;
        let Some(position) = down.iter().position(|held| *held == button) else {
            return false;
        };
        down.remove(position);
        if button != LEFT_BUTTON {
            return true;
        }
        let clicked = self.watching_monitor_at(at).and_then(|(viewer, local)| {
            let over = self
                .takeover_button_rect(viewer)
                .is_some_and(|rect| rect.contains(local));
            let view = self
                .shell
                .monitor_by_id(viewer)
                .and_then(|monitor| monitor.agent_view())?;
            (over && view.button_pressed).then_some(viewer)
        });
        for monitor in self.shell.monitors_mut() {
            if let Some(view) = monitor.agent_view_mut() {
                view.button_pressed = false;
            }
        }
        self.queue_redraw();
        if let Some(viewer) = clicked {
            self.take_over_watched(viewer);
        }
        true
    }

    /// Takes over the agent workspace that `viewer` shows.
    pub fn take_over_watched(&mut self, viewer: OutputId) {
        let number = self
            .shell
            .monitor_by_id(viewer)
            .and_then(|monitor| monitor.watched_agent_output())
            .and_then(|agent| self.shell.monitor_by_id(agent))
            .and_then(|agent| self.agent_workspaces.by_output(agent.output()))
            .map(|entry| entry.number);
        if let Some(number) = number {
            self.take_over_agent_workspace(number);
        }
    }

    /// Whether a scroll or a gesture at `at` lands on a watched agent workspace.
    pub fn pointer_over_agent_view(&self, at: Point<f64, Logical>) -> bool {
        self.watching_monitor_at(at).is_some()
    }

    /// A press on an agent workspace tile in Space Control. Returns whether it landed on one.
    pub fn agent_tile_press(&mut self, viewer: OutputId, local: Point<f64, Logical>) -> bool {
        let tile = self
            .shell
            .monitor_by_id(viewer)
            .and_then(|monitor| monitor.spacecontrol().agent_tile_at(local));
        self.agent_workspaces.pressed_tile = tile.and_then(|index| {
            let number = self.agent_workspaces.entries().get(index)?.number;
            Some(PressedTile {
                viewer,
                index,
                number,
            })
        });
        tile.is_some()
    }

    /// A release on the tile the press landed on opens it; on a paused tile, its buttons resume
    /// or stop the agent. Returns whether the press was on a tile.
    pub fn agent_tile_release(&mut self, viewer: OutputId, local: Point<f64, Logical>) -> bool {
        let Some(pressed) = self.agent_workspaces.pressed_tile.take() else {
            return false;
        };
        let Some(slot) = self
            .shell
            .monitor_by_id(viewer)
            .filter(|_| pressed.viewer == viewer)
            .and_then(|monitor| monitor.spacecontrol().agent_tile(pressed.index))
            .filter(|slot| slot.thumb.contains(local))
        else {
            return true;
        };
        let Some(entry) = self.agent_workspaces.pressed_entry(pressed) else {
            return true;
        };
        let (number, paused) = (entry.number, entry.output().is_none());
        if paused && resume_button(slot.thumb).contains(local) {
            self.resume_agent_workspace(number);
        } else if paused && scene::close_button(slot.thumb).contains(local) {
            self.stop_agent_workspace(number);
        } else {
            self.watch_agent_workspace(number);
        }
        self.queue_redraw();
        true
    }
}
