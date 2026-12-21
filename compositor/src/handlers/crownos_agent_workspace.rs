//! Delegation glue for `crownos_agent_workspace_v1`: the protocol lives in
//! [`protocols::crownos_agent_workspace`], the workspaces in
//! [`crate::state::agent_workspaces`].

use crownos_protocols::agent_workspace::v1::server::{
    crownos_agent_workspace_control_v1::CrownosAgentWorkspaceControlV1,
    crownos_agent_workspace_manager_v1::CrownosAgentWorkspaceManagerV1,
    crownos_agent_workspace_v1::CrownosAgentWorkspaceV1,
};
use protocols::crownos_agent_workspace::{
    AgentWorkspace, AgentWorkspaceGlobalData, AgentWorkspaceHandler, AgentWorkspaceState,
    UserRequest, WorkspaceSummary,
};
use wayland_server::{delegate_dispatch, delegate_global_dispatch};

use crate::state::State;

impl AgentWorkspaceHandler for State {
    fn agent_workspace_state(&mut self) -> &mut AgentWorkspaceState {
        &mut self.wayland.agent_workspace_state
    }

    fn create_agent_workspace(
        &mut self,
        workspace: AgentWorkspace,
        agent: &str,
        task: &str,
        pid: u32,
    ) {
        State::create_agent_workspace(self, workspace, agent, task, pid);
    }

    fn agent_workspace_task(&mut self, workspace: &AgentWorkspace, task: &str) {
        self.set_agent_workspace_task(workspace, task);
    }

    fn agent_workspace_acting_on(&mut self, workspace: &AgentWorkspace, window: &str) {
        self.agent_acting_on(workspace, window);
    }

    fn highlight_control(&mut self, workspace: &AgentWorkspace, window: &str, bounds: [i32; 4]) {
        self.highlight_agent_control(workspace, window, bounds);
    }

    fn agent_workspace_finished(&mut self, workspace: &AgentWorkspace) {
        self.finish_agent_workspace(workspace);
    }

    fn agent_workspace_left(&mut self, workspace: &AgentWorkspace) {
        State::agent_workspace_left(self, workspace);
    }

    fn agent_workspace_user_request(&mut self, request: UserRequest, identifier: &str) {
        State::agent_workspace_user_request(self, request, identifier);
    }

    fn agent_workspace_summaries(&self) -> Vec<WorkspaceSummary> {
        self.agent_workspaces
            .entries()
            .iter()
            .map(|entry| entry.summary())
            .collect()
    }
}

delegate_global_dispatch!(State: [CrownosAgentWorkspaceManagerV1: AgentWorkspaceGlobalData] => AgentWorkspaceState);
delegate_global_dispatch!(State: [CrownosAgentWorkspaceControlV1: AgentWorkspaceGlobalData] => AgentWorkspaceState);
delegate_dispatch!(State: [CrownosAgentWorkspaceManagerV1: ()] => AgentWorkspaceState);
delegate_dispatch!(State: [CrownosAgentWorkspaceV1: ()] => AgentWorkspaceState);
delegate_dispatch!(State: [CrownosAgentWorkspaceControlV1: ()] => AgentWorkspaceState);
