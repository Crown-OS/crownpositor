//! What the user does with an agent workspace: watch it, take it over, resume
//! the agent or stop it. Space Control, the Takeover button, the keybinds and
//! the bar's `crownos_agent_workspace_control_v1` all end up here.

use protocols::{crownos_agent_cursor::RevokeReason, crownos_agent_workspace::UserRequest};
use smithay::output::Output;

use super::{AUDIT, OUTPUT_PREFIX, Place, parse_identifier};
use crate::{
    shell::{Location, agent_view::AgentView, workspace::Workspace},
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

    /// Shows the agent workspace on the focused monitor, in place of what any other monitor
    /// or agent showed there. A paused one is a workspace of the user's, so that one is
    /// switched to instead.
    pub fn watch_agent_workspace(&mut self, number: u32) {
        let Some(index) = self.agent_workspaces.position_by_number(number) else {
            return;
        };
        let entry = &self.agent_workspaces.entries[index];
        let (color, finished) = (entry.color, entry.finished);
        let Some(viewer) = self.shell.focused_monitor().map(|monitor| monitor.id()) else {
            return;
        };
        match entry.place.clone() {
            Place::Paused { .. } => {
                let Some(location) = self.paused_location(index) else {
                    tracing::warn!(target: AUDIT, workspace = number, "a paused agent workspace cannot be found to watch");
                    return;
                };
                if let Some(index) = self
                    .shell
                    .monitor_by_id(location.output)
                    .and_then(|monitor| monitor.index_of(location.workspace))
                {
                    // An agent workspace shown there would hide it.
                    self.leave_agent_view(location.output);
                    self.shell.close_linked_overviews(location.output);
                    self.shell.activate_index(location.output, index);
                }
            }
            Place::Agent(output) => {
                let Some(agent) = self.shell.monitor(&output).map(|monitor| monitor.id()) else {
                    return;
                };
                for monitor in self.shell.monitors_mut() {
                    if monitor.id() != viewer && monitor.watched_agent_output() == Some(agent) {
                        monitor.set_agent_view(None);
                    }
                }
                self.shell.close_linked_overviews(viewer);
                if let Some(monitor) = self.shell.monitor_by_id_mut(viewer)
                    && monitor.watched_agent_output() != Some(agent)
                {
                    monitor.set_agent_view(Some(AgentView::watching(agent, color, finished)));
                }
                self.sync_agent_watch();
                tracing::info!(target: AUDIT, workspace = number, "the user watches an agent workspace");
            }
        }
        self.update_keyboard_focus();
        self.update_pointer_focus();
        self.queue_redraw();
    }

    /// Takes the monitor back from the agent workspace it shows, with no animation.
    pub fn leave_agent_view(&mut self, viewer: OutputId) {
        let Some(monitor) = self
            .shell
            .monitor_by_id_mut(viewer)
            .filter(|monitor| monitor.watched_agent_output().is_some())
        else {
            return;
        };
        monitor.set_agent_view(None);
        self.sync_agent_watch();
        self.update_keyboard_focus();
        self.queue_redraw();
    }

    pub(super) fn leave_agent_view_of(&mut self, output: &Output) {
        let Some(agent) = self.shell.monitor(output).map(|monitor| monitor.id()) else {
            return;
        };
        let mut left = false;
        for monitor in self.shell.monitors_mut() {
            if monitor.watched_agent_output() == Some(agent) {
                monitor.set_agent_view(None);
                left = true;
            }
        }
        if left {
            self.sync_agent_watch();
            self.update_keyboard_focus();
            self.queue_redraw();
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

        let created = self.shell.create_workspace(viewer);
        let workspace_index = if let Some(index) = created {
            index
        } else {
            let Some(monitor) = self.shell.monitor_by_id(viewer) else {
                return;
            };
            let index = monitor
                .workspaces()
                .iter()
                .position(Workspace::is_empty)
                .unwrap_or_else(|| monitor.active_index());
            tracing::warn!(target: AUDIT, workspace = number, index, "workspace limit reached, taking over on an existing workspace");
            index
        };
        let Some(workspace) = self
            .shell
            .monitor_by_id(viewer)
            .and_then(|monitor| monitor.workspaces().get(workspace_index))
            .map(|workspace| workspace.id())
        else {
            return;
        };
        self.revoke_agent_seats_on(agent, RevokeReason::Paused);
        let windows = self.agent_output_windows(agent);
        let to = Location {
            output: viewer,
            workspace,
        };
        for &window in &windows {
            if !self.shell.move_tile(window, to) {
                tracing::warn!(target: AUDIT, workspace = number, %window, "a window of the agent did not move to the user");
            }
        }
        self.shell.close_linked_overviews(viewer);
        self.shell.jump_to_index(viewer, workspace_index);
        if let Some(monitor) = self.shell.monitor_by_id_mut(viewer) {
            match monitor.watched_agent_output() {
                Some(watched) if watched == agent => {
                    if let Some(view) = monitor.agent_view_mut() {
                        view.take_over();
                    }
                }
                // Another agent's view would hide the workspace the user just got.
                Some(_) => monitor.set_agent_view(None),
                None => {}
            }
        }
        // Each agent hears that nobody watches it any more before this one hears it is paused.
        self.sync_agent_watch();

        self.pause_with_windows(index, workspace, created.is_some(), windows);
        let entry = &self.agent_workspaces.entries[index];
        if let Some(owner) = &entry.owner {
            owner.paused();
            self.wayland
                .agent_workspace_state
                .announce(&entry.summary());
        } else {
            self.forget_agent_workspace(index);
        }
        tracing::info!(target: AUDIT, workspace = number, "the user took over an agent workspace");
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

    /// Hands a paused workspace back to its agent: the agent's own windows, wherever the user
    /// put them, and nothing of the user's. When the user looks at it, they keep looking, now
    /// at the agent workspace.
    pub fn resume_agent_workspace(&mut self, number: u32) {
        let Some(index) = self.agent_workspaces.position_by_number(number) else {
            return;
        };
        let entry = &self.agent_workspaces.entries[index];
        let Place::Paused {
            workspace,
            temporary,
        } = entry.place
        else {
            return;
        };
        if entry.owner.is_none() {
            return;
        }
        let windows: Vec<WindowId> = entry
            .windows
            .iter()
            .copied()
            .filter(|id| self.shell.location(*id).is_some())
            .collect();
        let paused_at = self.user_workspace_location(workspace);
        let viewer = self.paused_location(index).and_then(|location| {
            self.shell
                .monitor_by_id(location.output)
                .filter(|monitor| {
                    !monitor.is_hidden()
                        && monitor.active().id() == location.workspace
                        && monitor.watched_agent_output().is_none()
                })
                .map(|monitor| monitor.id())
        });
        let Some(agent_output) = self.create_agent_output(&format!("{OUTPUT_PREFIX}{number}"))
        else {
            tracing::warn!(target: AUDIT, workspace = number, "resume declined: no agent output");
            return;
        };
        let Some((agent, to)) = self.shell.monitor(&agent_output).map(|monitor| {
            (
                monitor.id(),
                Location {
                    output: monitor.id(),
                    workspace: monitor.active().id(),
                },
            )
        }) else {
            // The output's pacing timer finds no record for it and takes it down.
            tracing::warn!(target: AUDIT, workspace = number, "resume declined: the agent output is not in the shell");
            return;
        };
        for window in windows {
            if !self.shell.move_tile(window, to) {
                tracing::warn!(target: AUDIT, workspace = number, %window, "a window of the agent stays with the user");
            }
        }
        if temporary
            && let Some(at) = paused_at
            && self.workspace_slot_is_empty(at)
        {
            self.shell.remove_workspace(at.output, at.workspace);
        }

        let entry = &mut self.agent_workspaces.entries[index];
        entry.place = Place::Agent(agent_output);
        entry.windows.clear();
        entry.finished = false;
        let (color, owner) = (entry.color, entry.owner.clone());
        if let Some(owner) = &owner {
            owner.resumed();
        }
        if let Some(monitor) = viewer.and_then(|viewer| self.shell.monitor_by_id_mut(viewer)) {
            monitor.set_agent_view(Some(AgentView::watching(agent, color, false)));
        }
        tracing::info!(target: AUDIT, workspace = number, "the user resumed an agent");
        let summary = self.agent_workspaces.entries[index].summary();
        self.wayland.agent_workspace_state.announce(&summary);
        self.agent_workspaces_changed();
        self.update_keyboard_focus();
        self.update_pointer_focus();
        self.queue_redraw();
    }

    /// Whether removing the workspace at `at` takes nothing from the user: it is empty, and so
    /// is the workspace at its index on each monitor linked to it, which would go with it.
    fn workspace_slot_is_empty(&self, at: Location) -> bool {
        let Some(index) = self
            .shell
            .monitor_by_id(at.output)
            .and_then(|monitor| monitor.index_of(at.workspace))
        else {
            return false;
        };
        self.shell.linked(at.output).into_iter().all(|output| {
            self.shell
                .monitor_by_id(output)
                .and_then(|monitor| monitor.workspaces().get(index))
                .is_none_or(Workspace::is_empty)
        })
    }

    /// Stop owners even if they never requested a cursor. Keep private windows off the user's screen.
    pub fn stop_all_agent_tasks(&mut self) {
        self.revoke_agents(RevokeReason::AllAgents);
        let owners: Vec<_> = self
            .agent_workspaces
            .entries
            .iter()
            .filter_map(|entry| entry.owner.clone())
            .collect();
        tracing::info!(target: AUDIT, count = owners.len(), "the user stopped all agent tasks");
        for owner in owners {
            owner.stopped();
            self.agent_workspace_left(&owner);
        }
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
        // With no monitor to take the windows over to, the agent output still stands.
        let still_out = self.agent_workspaces.entries[index].output().cloned();
        if let Some(owner) = self.agent_workspaces.entries[index].owner.take() {
            owner.stopped();
        }
        tracing::info!(target: AUDIT, workspace = number, "the user stopped an agent");
        self.forget_agent_workspace(index);
        if let Some(output) = still_out {
            if let Some(agent) = self.shell.monitor(&output).map(|monitor| monitor.id()) {
                self.revoke_agent_seats_on(agent, RevokeReason::User);
            }
            self.leave_agent_view_of(&output);
            // The shell keeps its windows, in the stash when no monitor is left.
            self.remove_compositor_output(&output);
        }
    }
}
