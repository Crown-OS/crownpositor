//! The workspace of each agent's own, behind `crownos_agent_workspace_v1`.
//!
//! Each agent workspace is a hidden output ([`crate::backend::agent_output`])
//! that only the agent's windows and cursors use. The user watches it from
//! Space Control, takes it over, which pauses the agent and gives its windows
//! to the user, and then resumes or stops the agent ([`user_requests`]).

mod acting;
pub mod palette;
mod user_requests;
mod view_input;

use std::time::Instant;

use crownos_config::schema::Scope as GrantScope;
use protocols::{
    crownos_agent_cursor::RevokeReason,
    crownos_agent_workspace::{AgentWorkspace, WorkspaceState, WorkspaceSummary},
};
use smithay::output::Output;

use crate::{
    backend::headless::LINGER,
    shell::{Location, agent_view::AgentTile},
    state::State,
    utils::{
        id::{OutputId, WindowId, WorkspaceId},
        privilege::may_drive_agents,
    },
};

const AUDIT: &str = "crownpositor::audit::agent_workspace";
/// The same limit as agent cursors: more agents share a desktop badly.
const MAX_WORKSPACES: usize = 8;
const IDENTIFIER_PREFIX: &str = "agent-";
const OUTPUT_PREFIX: &str = "AGENT-";

/// Where an agent workspace's windows are.
#[derive(Debug, Clone, PartialEq)]
pub enum Place {
    /// On the agent's own hidden output.
    Agent(Output),
    /// The user took over: on one of the user's workspaces. The workspace can move to another
    /// monitor or go away, so where it is now is looked up, not stored.
    Paused {
        workspace: WorkspaceId,
        temporary: bool,
    },
}

#[derive(Debug)]
pub struct AgentWorkspaceEntry {
    pub number: u32,
    pub agent: String,
    pub task: String,
    pub color: u32,
    pub pid: u32,
    /// The agent's object; `None` once the agent left.
    pub owner: Option<AgentWorkspace>,
    pub place: Place,
    pub finished: bool,
    empty_since: Option<Instant>,
    /// While paused, the agent's own windows, wherever the user put them. Resume takes back
    /// these and nothing else. Window ids are never reused, so a closed window's id stays
    /// harmless until it is pruned.
    windows: Vec<WindowId>,
    /// What the agent was last told by `watched`.
    watched: bool,
}

impl AgentWorkspaceEntry {
    pub fn identifier(&self) -> String {
        identifier(self.number)
    }

    pub fn state(&self) -> WorkspaceState {
        match self.place {
            Place::Paused { .. } => WorkspaceState::Paused,
            Place::Agent(_) if self.finished => WorkspaceState::Finished,
            Place::Agent(_) => WorkspaceState::Working,
        }
    }

    pub fn output(&self) -> Option<&Output> {
        match &self.place {
            Place::Agent(output) => Some(output),
            Place::Paused { .. } => None,
        }
    }

    pub fn summary(&self) -> WorkspaceSummary {
        WorkspaceSummary {
            identifier: self.identifier(),
            agent: self.agent.clone(),
            task: self.task.clone(),
            color: self.color,
            state: self.state(),
            pid: self.pid,
        }
    }

    fn is_owned_by(&self, workspace: &AgentWorkspace) -> bool {
        self.owner.as_ref() == Some(workspace)
    }
}

#[derive(Default)]
pub struct AgentWorkspaces {
    entries: Vec<AgentWorkspaceEntry>,
    created: u32,
    /// The Space Control tile a press landed on, for the release to act on.
    pub pressed_tile: Option<PressedTile>,
    /// The buttons whose press a watched agent workspace took. No client heard those
    /// presses, so no client hears their releases either.
    pub view_buttons_down: Vec<u32>,
}

/// A press on a Space Control agent tile. The release acts only on the agent workspace that the
/// press landed on, also when the tiles move between the press and the release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PressedTile {
    pub viewer: OutputId,
    pub index: usize,
    pub number: u32,
}

impl AgentWorkspaces {
    pub fn entries(&self) -> &[AgentWorkspaceEntry] {
        &self.entries
    }

    pub fn owns_output(&self, output: &Output) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.output() == Some(output))
    }

    pub fn by_number(&self, number: u32) -> Option<&AgentWorkspaceEntry> {
        self.entries.iter().find(|entry| entry.number == number)
    }

    pub fn by_identifier(&self, identifier: &str) -> Option<&AgentWorkspaceEntry> {
        self.by_number(parse_identifier(identifier)?)
    }

    pub fn by_output(&self, output: &Output) -> Option<&AgentWorkspaceEntry> {
        self.entries
            .iter()
            .find(|entry| entry.output() == Some(output))
    }

    /// The entry at the pressed tile, when it is still the agent workspace that the press
    /// landed on.
    pub fn pressed_entry(&self, pressed: PressedTile) -> Option<&AgentWorkspaceEntry> {
        self.entries
            .get(pressed.index)
            .filter(|entry| entry.number == pressed.number)
    }

    fn position_of(&self, workspace: &AgentWorkspace) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.is_owned_by(workspace))
    }

    fn position_by_number(&self, number: u32) -> Option<usize> {
        self.entries.iter().position(|entry| entry.number == number)
    }
}

pub fn identifier(number: u32) -> String {
    format!("{IDENTIFIER_PREFIX}{number}")
}

/// The number in `agent-<n>`.
pub fn parse_identifier(identifier: &str) -> Option<u32> {
    identifier.strip_prefix(IDENTIFIER_PREFIX)?.parse().ok()
}

impl State {
    pub fn create_agent_workspace(
        &mut self,
        owner: AgentWorkspace,
        agent: &str,
        task: &str,
        pid: u32,
    ) {
        // The global's filter checks the grant at bind only, as for agent cursors.
        if !self.owner_has_grant(&owner) {
            tracing::warn!(target: AUDIT, agent, "refused an agent workspace: the client has no grant");
            owner.closed();
            return;
        }
        if self.agent_workspaces.entries.len() >= MAX_WORKSPACES || self.shell.is_locked() {
            tracing::warn!(target: AUDIT, agent, "refused an agent workspace");
            owner.closed();
            return;
        }
        self.agent_workspaces.created += 1;
        let number = self.agent_workspaces.created;
        let Some(output) = self.create_agent_output(&format!("{OUTPUT_PREFIX}{number}")) else {
            owner.closed();
            return;
        };
        let color = palette::free_color(
            self.agent_workspaces
                .entries
                .iter()
                .map(|entry| entry.color),
        );
        owner.ready(&identifier(number), color);
        let entry = AgentWorkspaceEntry {
            number,
            agent: agent.to_owned(),
            task: task.to_owned(),
            color,
            pid,
            owner: Some(owner),
            place: Place::Agent(output),
            finished: false,
            empty_since: None,
            windows: Vec::new(),
            watched: false,
        };
        tracing::info!(target: AUDIT, agent, task, workspace = %entry.identifier(), "agent workspace created");
        self.wayland
            .agent_workspace_state
            .announce(&entry.summary());
        self.agent_workspaces.entries.push(entry);
        self.agent_workspaces_changed();
    }

    pub fn set_agent_workspace_task(&mut self, owner: &AgentWorkspace, task: &str) {
        self.update_agent_workspace(owner, |entry| {
            entry.task = task.to_owned();
            entry.finished = false;
        });
    }

    pub fn finish_agent_workspace(&mut self, owner: &AgentWorkspace) {
        self.update_agent_workspace(owner, |entry| entry.finished = true);
    }

    /// The agent left. Its workspace stays as it is; a paused one is the user's now.
    pub fn agent_workspace_left(&mut self, owner: &AgentWorkspace) {
        let Some(index) = self.agent_workspaces.position_of(owner) else {
            return;
        };
        let entry = &mut self.agent_workspaces.entries[index];
        entry.owner = None;
        entry.finished = true;
        tracing::info!(target: AUDIT, agent = entry.agent, workspace = %entry.identifier(), "agent left its workspace");
        if matches!(entry.place, Place::Paused { .. }) {
            self.forget_agent_workspace(index);
            return;
        }
        let summary = entry.summary();
        self.wayland.agent_workspace_state.announce(&summary);
        self.agent_workspaces_changed();
    }

    fn update_agent_workspace(
        &mut self,
        owner: &AgentWorkspace,
        change: impl FnOnce(&mut AgentWorkspaceEntry),
    ) {
        let Some(index) = self.granted_position(owner) else {
            return;
        };
        let entry = &mut self.agent_workspaces.entries[index];
        change(entry);
        let summary = entry.summary();
        self.wayland.agent_workspace_state.announce(&summary);
        self.agent_workspaces_changed();
    }

    /// Drops the record of an agent workspace whose output is already gone or never was.
    fn forget_agent_workspace(&mut self, index: usize) {
        let entry = self.agent_workspaces.entries.remove(index);
        tracing::info!(target: AUDIT, workspace = %entry.identifier(), "agent workspace removed");
        self.wayland
            .agent_workspace_state
            .announce_removed(&entry.identifier());
        if let Some(owner) = &entry.owner {
            owner.closed();
        }
        self.agent_workspaces_changed();
    }

    /// The pacing timer of an agent output asks this each tick. An output whose agent left
    /// stays while it has windows, and goes after it has stayed empty for a while.
    pub(crate) fn keep_agent_output(&mut self, output: &Output, now: Instant) -> bool {
        let empty = self.is_output_empty(output);
        let Some(index) = self
            .agent_workspaces
            .entries
            .iter()
            .position(|entry| entry.output() == Some(output))
        else {
            return false;
        };
        let entry = &mut self.agent_workspaces.entries[index];
        if entry.owner.is_some() || !empty {
            entry.empty_since = None;
            return true;
        }
        let since = *entry.empty_since.get_or_insert(now);
        if now.duration_since(since) < LINGER {
            return true;
        }
        self.leave_agent_view_of(output);
        self.forget_agent_workspace(index);
        false
    }

    /// Where a window launched or moved with `WORKSPACE=agent-<n>` goes. `None` when that
    /// workspace is gone or cannot be found now: such a window goes nowhere else.
    pub fn agent_workspace_location(&self, number: u32) -> Option<Location> {
        let index = self.agent_workspaces.position_by_number(number)?;
        match &self.agent_workspaces.entries[index].place {
            Place::Agent(output) => {
                let monitor = self.shell.monitor(output)?;
                Some(Location {
                    output: monitor.id(),
                    workspace: monitor.active().id(),
                })
            }
            Place::Paused { .. } => self.paused_location(index),
        }
    }

    /// `location` when it is a workspace of a shown monitor: neither the stash nor a hidden
    /// output is the user's.
    fn shown_location(&self, location: Location) -> Option<Location> {
        self.shell
            .monitor_by_id(location.output)
            .filter(|monitor| {
                !monitor.is_hidden() && monitor.index_of(location.workspace).is_some()
            })
            .map(|_| location)
    }

    /// The shown monitor that holds `workspace` now.
    fn user_workspace_location(&self, workspace: WorkspaceId) -> Option<Location> {
        self.shell
            .shown_monitors()
            .find(|monitor| monitor.index_of(workspace).is_some())
            .map(|monitor| Location {
                output: monitor.id(),
                workspace,
            })
    }

    /// Where a paused agent workspace is now, for the user and for windows sent to it: its
    /// own workspace, or, once a migration merged that away, the workspace an agent window is
    /// on.
    fn paused_location(&self, index: usize) -> Option<Location> {
        let entry = self.agent_workspaces.entries.get(index)?;
        let Place::Paused { workspace, .. } = entry.place else {
            return None;
        };
        self.user_workspace_location(workspace).or_else(|| {
            entry
                .windows
                .iter()
                .filter_map(|id| self.shell.location(*id))
                .find_map(|location| self.shown_location(location))
        })
    }

    /// A window launched or moved into agent workspace `number` belongs to that agent alone.
    /// While the workspace is paused it is recorded, so resume takes it back; while the agent
    /// works, being on its output says as much.
    pub(crate) fn track_agent_window(&mut self, number: u32, id: WindowId) {
        for entry in &mut self.agent_workspaces.entries {
            entry.windows.retain(|tracked| *tracked != id);
            if entry.number == number && matches!(entry.place, Place::Paused { .. }) {
                entry.windows.push(id);
            }
        }
    }

    /// Every window on an agent output, in the order its workspaces list them.
    fn agent_output_windows(&self, agent: OutputId) -> Vec<WindowId> {
        self.shell
            .monitor_by_id(agent)
            .map(|monitor| {
                monitor
                    .workspaces()
                    .iter()
                    .flat_map(|workspace| workspace.tiles().iter().map(|tile| tile.id()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Records the windows a pause gives the user as the agent's own, and as no other
    /// agent's.
    fn pause_with_windows(
        &mut self,
        index: usize,
        workspace: WorkspaceId,
        temporary: bool,
        windows: Vec<WindowId>,
    ) {
        for (other, entry) in self.agent_workspaces.entries.iter_mut().enumerate() {
            if other != index {
                entry.windows.retain(|id| !windows.contains(id));
            }
        }
        let entry = &mut self.agent_workspaces.entries[index];
        entry.place = Place::Paused {
            workspace,
            temporary,
        };
        entry.windows = windows;
    }

    /// An agent output that goes by any other way than a takeover or the end of its linger:
    /// the agent is paused, and the shell moves its windows to a monitor of the user's. Must
    /// not remove an output itself, since it runs while one is being removed.
    pub(crate) fn agent_output_leaving(&mut self, output: &Output) {
        let Some(index) = self
            .agent_workspaces
            .entries
            .iter()
            .position(|entry| entry.output() == Some(output))
        else {
            return;
        };
        let Some((agent, workspace)) = self.shell.monitor(output).map(|monitor| {
            let workspace = monitor
                .workspaces()
                .iter()
                .find(|workspace| !workspace.is_empty())
                .unwrap_or_else(|| monitor.active())
                .id();
            (monitor.id(), workspace)
        }) else {
            return;
        };
        tracing::warn!(target: AUDIT, workspace = %self.agent_workspaces.entries[index].identifier(), "an agent output went away; the agent is paused");
        self.leave_agent_view_of(output);
        self.revoke_agent_seats_on(agent, RevokeReason::Paused);
        if self.agent_workspaces.entries[index].owner.is_none() {
            self.forget_agent_workspace(index);
            return;
        }
        let windows = self.agent_output_windows(agent);
        self.pause_with_windows(index, workspace, true, windows);
        let entry = &self.agent_workspaces.entries[index];
        if let Some(owner) = &entry.owner {
            owner.paused();
        }
        let summary = entry.summary();
        self.wayland.agent_workspace_state.announce(&summary);
        self.agent_workspaces_changed();
    }

    /// Brings the records up to date with the shell, each loop iteration and after an output
    /// came or went: closed windows are forgotten, Space Control follows a paused workspace
    /// that moved, and each agent hears whether it is watched.
    pub fn reconcile_agent_workspaces(&mut self) {
        if self.agent_workspaces.entries.is_empty() {
            return;
        }
        let shell = &self.shell;
        for entry in &mut self.agent_workspaces.entries {
            entry.windows.retain(|id| shell.location(*id).is_some());
        }
        // Only a paused workspace moves without a change to the records, so the tiles are
        // rebuilt only when one did.
        let moved = self.shell.agent_tiles().len() != self.agent_workspaces.entries.len()
            || self
                .shell
                .agent_tiles()
                .iter()
                .enumerate()
                .any(|(index, tile)| {
                    tile.paused
                        != self
                            .paused_location(index)
                            .map(|location| (location.output, location.workspace))
                });
        if moved && self.refresh_agent_tiles() {
            self.queue_redraw();
        }
        self.sync_agent_watch();
    }

    /// Tells each agent whether a monitor shows its workspace now, when that changed. The
    /// ends go out first, so a monitor that switches from one agent to another reports the
    /// old one before the new one.
    pub(super) fn sync_agent_watch(&mut self) {
        let mut changes = Vec::new();
        for entry in &mut self.agent_workspaces.entries {
            let watched = entry
                .output()
                .and_then(|output| self.shell.monitor(output))
                .is_some_and(|agent| {
                    self.shell
                        .shown_monitors()
                        .any(|monitor| monitor.watched_agent_output() == Some(agent.id()))
                });
            if entry.watched == watched {
                continue;
            }
            entry.watched = watched;
            if let Some(owner) = &entry.owner {
                changes.push((watched, owner.clone()));
            }
        }
        for (watched, owner) in ordered_watch_changes(changes) {
            owner.watched(watched);
        }
    }

    /// Whether the client of `owner` still holds the grant the manager global asks for.
    fn owner_has_grant(&self, owner: &AgentWorkspace) -> bool {
        owner.client().is_some_and(|client| {
            may_drive_agents(
                &client,
                &self.wayland.context_grants,
                &self.wayland.trusted_executables,
                GrantScope::WaylandAgentCursor,
            )
        })
    }

    /// The entry of `owner` while its client holds the grant. An owner that lost it is cut
    /// off at once, as at the next grant check.
    fn granted_position(&mut self, owner: &AgentWorkspace) -> Option<usize> {
        let index = self.agent_workspaces.position_of(owner)?;
        if self.owner_has_grant(owner) {
            return Some(index);
        }
        self.revoke_agent_workspace(owner);
        None
    }

    /// Cuts an agent off its workspace when its grant ended: its seats there go, its object
    /// is closed and hears nothing more, and its windows stay, so the user can watch the
    /// workspace and take them over, or keeps them when it was paused.
    fn revoke_agent_workspace(&mut self, owner: &AgentWorkspace) {
        let Some(index) = self.agent_workspaces.position_of(owner) else {
            return;
        };
        let entry = &self.agent_workspaces.entries[index];
        tracing::info!(target: AUDIT, agent = entry.agent, workspace = %entry.identifier(), "agent workspace grant withdrawn");
        let agent = entry
            .output()
            .and_then(|output| self.shell.monitor(output))
            .map(|monitor| monitor.id());
        if let Some(agent) = agent {
            self.revoke_agent_seats_on(agent, RevokeReason::User);
        }
        owner.closed();
        self.agent_workspace_left(owner);
    }

    /// Cuts off every agent whose grant was withdrawn or expired since it made its workspace.
    pub(crate) fn revoke_lost_agent_workspaces(&mut self) {
        let lost: Vec<AgentWorkspace> = self
            .agent_workspaces
            .entries
            .iter()
            .filter_map(|entry| entry.owner.clone())
            .filter(|owner| !self.owner_has_grant(owner))
            .collect();
        for owner in lost {
            self.revoke_agent_workspace(&owner);
        }
    }

    /// Whether windows on this output belong to an agent: the shared `HEADLESS-1` or an
    /// agent's own output.
    pub fn is_agent_output(&self, id: OutputId) -> bool {
        self.shell.monitor_by_id(id).is_some_and(|monitor| {
            let output = monitor.output();
            self.virtual_outputs.compositor_owned() == Some(output)
                || self.agent_workspaces.owns_output(output)
        })
    }

    /// Space Control, the agent views and the bar's chips follow the list.
    fn agent_workspaces_changed(&mut self) {
        let entries: Vec<(OutputId, u32, bool)> = self
            .agent_workspaces
            .entries
            .iter()
            .filter_map(|entry| {
                let monitor = self.shell.monitor(entry.output()?)?;
                Some((monitor.id(), entry.color, entry.finished))
            })
            .collect();
        for monitor in self.shell.monitors_mut() {
            let Some(view) = monitor.agent_view_mut() else {
                continue;
            };
            let Some(agent) = view.agent_output() else {
                continue;
            };
            if let Some((_, color, finished)) = entries.iter().find(|(id, ..)| *id == agent) {
                view.set_color(*color);
                view.set_finished(*finished);
            }
        }
        self.refresh_agent_tiles();
        self.sync_agent_watch();
        self.queue_redraw();
    }

    /// Hands Space Control the tiles as the records and the shell stand now. Returns whether
    /// they changed.
    fn refresh_agent_tiles(&mut self) -> bool {
        let tiles = self
            .agent_workspaces
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| AgentTile {
                number: entry.number,
                output: entry
                    .output()
                    .and_then(|output| self.shell.monitor(output))
                    .map(|monitor| monitor.id()),
                paused: self
                    .paused_location(index)
                    .map(|location| (location.output, location.workspace)),
                agent: entry.agent.clone(),
                task: entry.task.clone(),
                color: entry.color,
                state: entry.state(),
            })
            .collect();
        self.shell.set_agent_tiles(tiles)
    }
}

/// Watch changes with every end before every start.
fn ordered_watch_changes<T>(mut changes: Vec<(bool, T)>) -> Vec<(bool, T)> {
    changes.sort_by_key(|(watched, _)| *watched);
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_switch_between_agents_reports_the_end_first() {
        let changes = vec![(true, "agent-2"), (false, "agent-1"), (true, "agent-3")];
        assert_eq!(
            ordered_watch_changes(changes),
            [(false, "agent-1"), (true, "agent-2"), (true, "agent-3")]
        );
    }

    fn paused_entry(number: u32) -> AgentWorkspaceEntry {
        AgentWorkspaceEntry {
            number,
            agent: "codex".to_owned(),
            task: String::new(),
            color: 0,
            pid: 0,
            owner: None,
            place: Place::Paused {
                workspace: WorkspaceId::from_raw(1),
                temporary: true,
            },
            finished: false,
            empty_since: None,
            windows: Vec::new(),
            watched: false,
        }
    }

    fn press_on(workspaces: &AgentWorkspaces, index: usize) -> Option<PressedTile> {
        let number = workspaces.entries().get(index)?.number;
        Some(PressedTile {
            viewer: OutputId::from_raw(7),
            index,
            number,
        })
    }

    #[test]
    fn a_release_acts_on_the_pressed_workspace_when_the_tiles_stay() {
        let workspaces = AgentWorkspaces {
            entries: vec![paused_entry(1), paused_entry(2), paused_entry(3)],
            ..AgentWorkspaces::default()
        };
        let pressed = press_on(&workspaces, 1);
        let released = pressed.and_then(|pressed| workspaces.pressed_entry(pressed));
        assert_eq!(released.map(|entry| entry.number), Some(2));
    }

    #[test]
    fn a_release_does_nothing_when_another_workspace_moved_onto_the_tile() {
        let mut workspaces = AgentWorkspaces {
            entries: vec![paused_entry(1), paused_entry(2), paused_entry(3)],
            ..AgentWorkspaces::default()
        };
        let pressed = press_on(&workspaces, 1);
        workspaces.entries.remove(0);
        let released = pressed.and_then(|pressed| workspaces.pressed_entry(pressed));
        assert_eq!(released.map(|entry| entry.number), None);
    }
}
