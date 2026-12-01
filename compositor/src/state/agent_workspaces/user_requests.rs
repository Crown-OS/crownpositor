//! What the user does with an agent workspace: watch it, take it over, resume
//! the agent or stop it. Space Control, the Takeover button, the keybinds and
//! the bar's `crownos_agent_workspace_control_v1` all end up here.

use protocols::{crownos_agent_cursor::RevokeReason, crownos_agent_workspace::UserRequest};
use smithay::output::Output;

use super::{AUDIT, OUTPUT_PREFIX, Place, parse_identifier};
use crate::{
    shell::{Location, agent_view::AgentView},
    state::State,
    utils::id::{OutputId, WindowId},
};

impl State {
    pub fn agent_workspace_user_request(&mut self, request: UserRequest, identifier: &str) {
        let Some(number) = parse_identifier(identifier) else {
            return;
        };
        match request {
            UserRequest::Watch => self.watch_agent_workspace(number),
            UserRequest::TakeOver => self.take_over_agent_workspace(number),
            UserRequest::Resume => self.resume_agent_workspace(number),
            UserRequest::Stop => self.stop_agent_workspace(number),
        }
    }

    /// Shows the agent workspace on the focused monitor. A paused one is a workspace of the
    /// user's, so that one is switched to instead. The agent whose workspace the monitor
    /// showed before is told that the user stopped watching.
    pub fn watch_agent_workspace(&mut self, number: u32) {
        let Some(entry) = self.agent_workspaces.by_number(number) else {
            return;
        };
        let (color, finished, owner) = (entry.color, entry.finished, entry.owner.clone());
        let Some(viewer) = self.shell.focused_monitor().map(|monitor| monitor.id()) else {
            return;
        };
        match entry.place.clone() {
            Place::Paused { output, workspace } => {
                if let Some(index) = self
                    .shell
                    .monitor_by_id(output)
                    .and_then(|monitor| monitor.index_of(workspace))
                {
                    self.shell.close_linked_overviews(output);
                    self.shell.activate_index(output, index);
                }
            }
            Place::Agent(output) => {
                let Some(agent) = self.shell.monitor(&output).map(|monitor| monitor.id()) else {
                    return;
                };
                self.leave_agent_view_of(&output);
                self.leave_agent_view(viewer);
                self.shell.close_linked_overviews(viewer);
                if let Some(monitor) = self.shell.monitor_by_id_mut(viewer) {
                    monitor.set_agent_view(Some(AgentView::watching(agent, color, finished)));
                }
                if let Some(owner) = owner {
                    owner.watched(true);
                }
                tracing::info!(target: AUDIT, workspace = number, "the user watches an agent workspace");
            }
        }
        self.update_keyboard_focus();
        self.queue_redraw();
    }

    /// Takes the monitor back from the agent workspace it shows, with no animation.
    pub fn leave_agent_view(&mut self, viewer: OutputId) {
        let Some(agent) = self.shell.monitor_by_id_mut(viewer).and_then(|monitor| {
            let agent = monitor.watched_agent_output();
            monitor.set_agent_view(None);
            agent
        }) else {
            return;
        };
        let owner = self
            .shell
            .monitor_by_id(agent)
            .and_then(|monitor| self.agent_workspaces.by_output(monitor.output()))
            .and_then(|entry| entry.owner.clone());
        if let Some(owner) = owner {
            owner.watched(false);
        }
        self.update_keyboard_focus();
        self.queue_redraw();
    }

    pub(super) fn leave_agent_view_of(&mut self, output: &Output) {
        let viewers: Vec<OutputId> = self
            .shell
            .shown_monitors()
            .filter(|monitor| {
                monitor.watched_agent_output() == self.shell.monitor(output).map(|agent| agent.id())
            })
            .map(|monitor| monitor.id())
            .collect();
        for viewer in viewers {
            self.leave_agent_view(viewer);
        }
    }

    /// Pauses the agent and gives its windows to the user: on a new workspace of the monitor
    /// that shows it, or of the focused monitor.
    pub fn take_over_agent_workspace(&mut self, number: u32) {
        let Some(index) = self.agent_workspaces.position_by_number(number) else {
            return;
        };
        let Place::Agent(output) = self.agent_workspaces.entries[index].place.clone() else {
            return;
        };
        let Some(agent) = self.shell.monitor(&output).map(|monitor| monitor.id()) else {
            return;
        };
        let viewer = self
            .shell
            .viewer_of(&output)
            .or_else(|| self.shell.focused_monitor())
            .map(|monitor| monitor.id());
        let Some(viewer) = viewer else {
            return;
        };

        self.revoke_agent_seats_on(agent, RevokeReason::Paused);
        let Some(workspace_index) = self.shell.create_workspace(viewer) else {
            return;
        };
        let Some(workspace) = self
            .shell
            .monitor_by_id(viewer)
            .and_then(|monitor| monitor.workspaces().get(workspace_index))
            .map(|workspace| workspace.id())
        else {
            return;
        };
        self.move_agent_windows(
            agent,
            Location {
                output: viewer,
                workspace,
            },
        );
        self.shell.close_linked_overviews(viewer);
        self.shell.jump_to_index(viewer, workspace_index);
        if let Some(monitor) = self.shell.monitor_by_id_mut(viewer) {
            match monitor.agent_view_mut() {
                Some(view) if view.agent_output() == Some(agent) => view.take_over(),
                _ => {}
            }
        }

        let entry = &mut self.agent_workspaces.entries[index];
        entry.place = Place::Paused {
            output: viewer,
            workspace,
        };
        if let Some(owner) = &entry.owner {
            owner.paused();
        }
        tracing::info!(target: AUDIT, workspace = number, "the user took over an agent workspace");
        let summary = entry.summary();
        self.wayland.agent_workspace_state.announce(&summary);
        self.remove_compositor_output(&output);
        self.agent_workspaces_changed();
        if let Some(window) = self.shell.monitor_by_id(viewer).and_then(|monitor| {
            monitor
                .workspace(workspace)
                .and_then(|workspace| workspace.stacking_order().next())
                .map(|tile| tile.id())
        }) {
            self.shell.focus_window(window);
        }
        self.update_keyboard_focus();
        self.queue_redraw();
    }

    /// Hands a paused workspace back to its agent. When the user looks at it, they keep
    /// looking, now at the agent workspace. A monitor that shows another agent workspace in
    /// front of it keeps showing that one.
    pub fn resume_agent_workspace(&mut self, number: u32) {
        let Some(index) = self.agent_workspaces.position_by_number(number) else {
            return;
        };
        let entry = &self.agent_workspaces.entries[index];
        let Place::Paused { output, workspace } = entry.place else {
            return;
        };
        if entry.owner.is_none() {
            return;
        }
        let Some(agent_output) = self.create_agent_output(&format!("{OUTPUT_PREFIX}{number}"))
        else {
            return;
        };
        let Some(agent) = self.shell.monitor(&agent_output).map(|monitor| {
            (
                monitor.id(),
                Location {
                    output: monitor.id(),
                    workspace: monitor.active().id(),
                },
            )
        }) else {
            return;
        };
        let watched = self.shell.monitor_by_id(output).is_some_and(|monitor| {
            monitor.active().id() == workspace && monitor.watched_agent_output().is_none()
        });
        let windows: Vec<WindowId> = self
            .shell
            .monitor_by_id(output)
            .and_then(|monitor| monitor.workspace(workspace))
            .map(|workspace| workspace.tiles().iter().map(|tile| tile.id()).collect())
            .unwrap_or_default();
        for window in windows {
            self.shell.move_tile(window, agent.1);
        }
        self.shell.remove_workspace(output, workspace);

        let entry = &mut self.agent_workspaces.entries[index];
        entry.place = Place::Agent(agent_output);
        entry.finished = false;
        let (color, owner) = (entry.color, entry.owner.clone());
        if let Some(owner) = &owner {
            owner.resumed();
        }
        if watched && let Some(monitor) = self.shell.monitor_by_id_mut(output) {
            monitor.set_agent_view(Some(AgentView::watching(agent.0, color, false)));
            if let Some(owner) = &owner {
                owner.watched(true);
            }
        }
        tracing::info!(target: AUDIT, workspace = number, "the user resumed an agent");
        let summary = self.agent_workspaces.entries[index].summary();
        self.wayland.agent_workspace_state.announce(&summary);
        self.agent_workspaces_changed();
        self.update_keyboard_focus();
        self.queue_redraw();
    }

    /// Ends the agent's task. Its windows stay with the user.
    pub fn stop_agent_workspace(&mut self, number: u32) {
        if self
            .agent_workspaces
            .by_number(number)
            .is_some_and(|entry| matches!(entry.place, Place::Agent(_)))
        {
            self.take_over_agent_workspace(number);
        }
        let Some(index) = self.agent_workspaces.position_by_number(number) else {
            return;
        };
        if let Some(owner) = self.agent_workspaces.entries[index].owner.take() {
            owner.stopped();
        }
        tracing::info!(target: AUDIT, workspace = number, "the user stopped an agent");
        self.forget_agent_workspace(index);
    }

    /// Moves every window of an agent output to `to`, in stacking order.
    fn move_agent_windows(&mut self, agent: OutputId, to: Location) {
        let windows: Vec<WindowId> = self
            .shell
            .monitor_by_id(agent)
            .map(|monitor| {
                monitor
                    .workspaces()
                    .iter()
                    .flat_map(|workspace| workspace.tiles().iter().map(|tile| tile.id()))
                    .collect()
            })
            .unwrap_or_default();
        for window in windows {
            self.shell.move_tile(window, to);
        }
    }
}
