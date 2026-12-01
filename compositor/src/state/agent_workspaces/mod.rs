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

use protocols::crownos_agent_workspace::{AgentWorkspace, WorkspaceState, WorkspaceSummary};
use smithay::output::Output;

use crate::{
    backend::headless::LINGER,
    shell::{Location, agent_view::AgentTile},
    state::State,
    utils::id::{OutputId, WorkspaceId},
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
    /// The user took over: on one of the user's workspaces.
    Paused {
        output: OutputId,
        workspace: WorkspaceId,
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
        let Some(index) = self.agent_workspaces.position_of(owner) else {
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

    /// Where a window launched with `WORKSPACE=agent-<n>` maps.
    pub fn agent_workspace_location(&self, number: u32) -> Option<Location> {
        match &self.agent_workspaces.by_number(number)?.place {
            Place::Agent(output) => {
                let monitor = self.shell.monitor(output)?;
                Some(Location {
                    output: monitor.id(),
                    workspace: monitor.active().id(),
                })
            }
            Place::Paused { output, workspace } => Some(Location {
                output: *output,
                workspace: *workspace,
            }),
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
        let tiles = self
            .agent_workspaces
            .entries
            .iter()
            .map(|entry| AgentTile {
                number: entry.number,
                output: entry
                    .output()
                    .and_then(|output| self.shell.monitor(output))
                    .map(|monitor| monitor.id()),
                paused: match entry.place {
                    Place::Paused { output, workspace } => Some((output, workspace)),
                    Place::Agent(_) => None,
                },
                agent: entry.agent.clone(),
                task: entry.task.clone(),
                color: entry.color,
                state: entry.state(),
            })
            .collect();
        self.shell.set_agent_tiles(tiles);
        self.queue_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paused_entry(number: u32) -> AgentWorkspaceEntry {
        AgentWorkspaceEntry {
            number,
            agent: "codex".to_owned(),
            task: String::new(),
            color: 0,
            pid: 0,
            owner: None,
            place: Place::Paused {
                output: OutputId::from_raw(1),
                workspace: WorkspaceId::from_raw(1),
            },
            finished: false,
            empty_since: None,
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
