//! Server-side `crownos_agent_workspace_v1`: a workspace of each agent's own, and the user's
//! takeover of it.
//!
//! The manager global is for the agent daemon, the control global for the shell. Where an agent
//! workspace lives, how it is drawn and what a takeover moves is the compositor's business through
//! [`AgentWorkspaceHandler`]; this module only validates, routes and fans events out to the
//! shell.

mod dispatch;

use crownos_protocols::agent_workspace::v1::server::{
    crownos_agent_workspace_control_v1::{self, CrownosAgentWorkspaceControlV1},
    crownos_agent_workspace_manager_v1::CrownosAgentWorkspaceManagerV1,
    crownos_agent_workspace_v1::CrownosAgentWorkspaceV1,
};
use wayland_server::{Client, DisplayHandle, Resource, backend::GlobalId};

pub use dispatch::AgentWorkspaceDispatch;

pub const VERSION: u32 = 1;
pub const MAX_TEXT_LEN: usize = 32;

/// What the user can see of an agent workspace's progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceState {
    Working,
    Finished,
    Paused,
}

impl From<WorkspaceState> for crownos_agent_workspace_control_v1::State {
    fn from(state: WorkspaceState) -> Self {
        match state {
            WorkspaceState::Working => Self::Working,
            WorkspaceState::Finished => Self::Finished,
            WorkspaceState::Paused => Self::Paused,
        }
    }
}

/// One agent workspace as the shell sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSummary {
    pub identifier: String,
    pub agent: String,
    pub task: String,
    pub color: u32,
    pub state: WorkspaceState,
    pub pid: u32,
}

/// What the shell asks for one agent workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserRequest {
    Watch,
    TakeOver,
    Resume,
    Stop,
}

/// What the compositor provides for this protocol to be delegated to [`AgentWorkspaceState`].
pub trait AgentWorkspaceHandler {
    fn agent_workspace_state(&mut self) -> &mut AgentWorkspaceState;
    /// Makes the workspace and answers on `workspace` with `ready` or `closed`.
    fn create_agent_workspace(
        &mut self,
        workspace: AgentWorkspace,
        agent: &str,
        task: &str,
        pid: u32,
    );
    fn agent_workspace_task(&mut self, workspace: &AgentWorkspace, task: &str);
    fn agent_workspace_acting_on(&mut self, workspace: &AgentWorkspace, window: &str);
    fn highlight_control(&mut self, workspace: &AgentWorkspace, window: &str, bounds: [i32; 4]);
    fn agent_workspace_finished(&mut self, workspace: &AgentWorkspace);
    /// The agent destroyed the object or went away.
    fn agent_workspace_left(&mut self, workspace: &AgentWorkspace);
    fn agent_workspace_user_request(&mut self, request: UserRequest, identifier: &str);
    /// Every agent workspace, for a shell client that binds the control global.
    fn agent_workspace_summaries(&self) -> Vec<WorkspaceSummary>;
}

/// Global data: which clients may see a global.
pub struct AgentWorkspaceGlobalData {
    filter: Box<dyn Fn(&Client) -> bool + Send + Sync>,
}

/// The compositor's handle on one agent's workspace object, through which its events go out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentWorkspace(CrownosAgentWorkspaceV1);

impl AgentWorkspace {
    pub fn is_alive(&self) -> bool {
        self.0.is_alive()
    }

    pub fn client(&self) -> Option<Client> {
        self.0.client()
    }

    pub fn ready(&self, identifier: &str, color: u32) {
        self.0.ready(identifier.to_owned(), color);
    }

    pub fn watched(&self, watched: bool) {
        self.0.watched(u32::from(watched));
    }

    pub fn paused(&self) {
        self.0.paused();
    }

    pub fn resumed(&self) {
        self.0.resumed();
    }

    pub fn stopped(&self) {
        self.0.stopped();
    }

    pub fn closed(&self) {
        self.0.closed();
    }
}

/// Delegate type for both globals of the protocol.
pub struct AgentWorkspaceState {
    manager: GlobalId,
    control: GlobalId,
    controls: Vec<CrownosAgentWorkspaceControlV1>,
}

impl AgentWorkspaceState {
    pub fn new<D, A, S>(display: &DisplayHandle, agent_filter: A, shell_filter: S) -> Self
    where
        D: AgentWorkspaceDispatch,
        A: Fn(&Client) -> bool + Send + Sync + 'static,
        S: Fn(&Client) -> bool + Send + Sync + 'static,
    {
        let manager = display.create_global::<D, CrownosAgentWorkspaceManagerV1, _>(
            2,
            AgentWorkspaceGlobalData {
                filter: Box::new(agent_filter),
            },
        );
        let control = display.create_global::<D, CrownosAgentWorkspaceControlV1, _>(
            VERSION,
            AgentWorkspaceGlobalData {
                filter: Box::new(shell_filter),
            },
        );
        Self {
            manager,
            control,
            controls: Vec::new(),
        }
    }

    pub fn globals(&self) -> [GlobalId; 2] {
        [self.manager.clone(), self.control.clone()]
    }

    /// Tells every shell client that an agent workspace was added or changed.
    pub fn announce(&self, summary: &WorkspaceSummary) {
        for control in &self.controls {
            send_summary(control, summary);
            control.done();
        }
    }

    /// Tells every shell client that an agent workspace is gone.
    pub fn announce_removed(&self, identifier: &str) {
        for control in &self.controls {
            control.removed(identifier.to_owned());
            control.done();
        }
    }

    fn record(&mut self, control: CrownosAgentWorkspaceControlV1) {
        self.controls.push(control);
    }

    fn forget(&mut self, control: &CrownosAgentWorkspaceControlV1) {
        self.controls.retain(|known| known != control);
    }
}

fn send_summary(control: &CrownosAgentWorkspaceControlV1, summary: &WorkspaceSummary) {
    control.agent_workspace(
        summary.identifier.clone(),
        summary.agent.clone(),
        summary.task.clone(),
        summary.color,
        summary.state.into(),
        summary.pid,
    );
}

/// Whether an agent name or a task tag is one the protocol allows.
pub fn is_valid_text(text: &str) -> bool {
    !text.is_empty() && text.len() <= MAX_TEXT_LEN && !text.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::is_valid_text;

    #[test]
    fn text_is_short_and_printable() {
        assert!(is_valid_text("Edit website text"));
        assert!(!is_valid_text(""));
        assert!(!is_valid_text("a\nb"));
        assert!(!is_valid_text(&"x".repeat(33)));
    }
}
