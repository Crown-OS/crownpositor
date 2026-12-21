//! Request routing for `crownos_agent_workspace_v1`.

use crownos_protocols::agent_workspace::v1::server::{
    crownos_agent_workspace_control_v1::{self, CrownosAgentWorkspaceControlV1},
    crownos_agent_workspace_manager_v1::{self, CrownosAgentWorkspaceManagerV1},
    crownos_agent_workspace_v1::{self, CrownosAgentWorkspaceV1},
};
use wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, backend::ClientId,
};

use super::{
    AgentWorkspace, AgentWorkspaceGlobalData, AgentWorkspaceHandler, AgentWorkspaceState,
    UserRequest, is_valid_text, send_summary,
};

/// The bounds every impl in this module shares, named once.
pub trait AgentWorkspaceDispatch:
    GlobalDispatch<CrownosAgentWorkspaceManagerV1, AgentWorkspaceGlobalData>
    + GlobalDispatch<CrownosAgentWorkspaceControlV1, AgentWorkspaceGlobalData>
    + Dispatch<CrownosAgentWorkspaceManagerV1, ()>
    + Dispatch<CrownosAgentWorkspaceV1, ()>
    + Dispatch<CrownosAgentWorkspaceControlV1, ()>
    + AgentWorkspaceHandler
    + 'static
{
}

impl<D> AgentWorkspaceDispatch for D where
    D: GlobalDispatch<CrownosAgentWorkspaceManagerV1, AgentWorkspaceGlobalData>
        + GlobalDispatch<CrownosAgentWorkspaceControlV1, AgentWorkspaceGlobalData>
        + Dispatch<CrownosAgentWorkspaceManagerV1, ()>
        + Dispatch<CrownosAgentWorkspaceV1, ()>
        + Dispatch<CrownosAgentWorkspaceControlV1, ()>
        + AgentWorkspaceHandler
        + 'static
{
}

impl<D: AgentWorkspaceDispatch>
    GlobalDispatch<CrownosAgentWorkspaceManagerV1, AgentWorkspaceGlobalData, D>
    for AgentWorkspaceState
{
    fn bind(
        _state: &mut D,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<CrownosAgentWorkspaceManagerV1>,
        _global_data: &AgentWorkspaceGlobalData,
        data_init: &mut DataInit<'_, D>,
    ) {
        data_init.init(resource, ());
    }

    fn can_view(client: Client, global_data: &AgentWorkspaceGlobalData) -> bool {
        (global_data.filter)(&client)
    }
}

impl<D: AgentWorkspaceDispatch>
    GlobalDispatch<CrownosAgentWorkspaceControlV1, AgentWorkspaceGlobalData, D>
    for AgentWorkspaceState
{
    fn bind(
        state: &mut D,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<CrownosAgentWorkspaceControlV1>,
        _global_data: &AgentWorkspaceGlobalData,
        data_init: &mut DataInit<'_, D>,
    ) {
        let control = data_init.init(resource, ());
        for summary in state.agent_workspace_summaries() {
            send_summary(&control, &summary);
        }
        control.done();
        state.agent_workspace_state().record(control);
    }

    fn can_view(client: Client, global_data: &AgentWorkspaceGlobalData) -> bool {
        (global_data.filter)(&client)
    }
}

impl<D: AgentWorkspaceDispatch> Dispatch<CrownosAgentWorkspaceManagerV1, (), D>
    for AgentWorkspaceState
{
    fn request(
        state: &mut D,
        _client: &Client,
        manager: &CrownosAgentWorkspaceManagerV1,
        request: crownos_agent_workspace_manager_v1::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, D>,
    ) {
        use crownos_agent_workspace_manager_v1::{Error, Request};

        let Request::Create {
            id,
            agent,
            task,
            pid,
        } = request
        else {
            return;
        };
        if !is_valid_text(&agent) || !is_valid_text(&task) {
            return manager.post_error(Error::InvalidText, "invalid agent name or task");
        }
        let workspace = AgentWorkspace(data_init.init(id, ()));
        state.create_agent_workspace(workspace, &agent, &task, pid);
    }
}

impl<D: AgentWorkspaceDispatch> Dispatch<CrownosAgentWorkspaceV1, (), D> for AgentWorkspaceState {
    fn request(
        state: &mut D,
        _client: &Client,
        resource: &CrownosAgentWorkspaceV1,
        request: crownos_agent_workspace_v1::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        use crownos_agent_workspace_v1::Request;

        let workspace = AgentWorkspace(resource.clone());
        match request {
            Request::SetTask { task } if is_valid_text(&task) => {
                state.agent_workspace_task(&workspace, &task);
            }
            Request::ActingOn { window } => state.agent_workspace_acting_on(&workspace, &window),
            Request::Highlight {
                window,
                x,
                y,
                width,
                height,
            } => state.highlight_control(&workspace, &window, [x, y, width, height]),
            Request::Finish => state.agent_workspace_finished(&workspace),
            _ => {}
        }
    }

    fn destroyed(state: &mut D, _client: ClientId, resource: &CrownosAgentWorkspaceV1, _data: &()) {
        state.agent_workspace_left(&AgentWorkspace(resource.clone()));
    }
}

impl<D: AgentWorkspaceDispatch> Dispatch<CrownosAgentWorkspaceControlV1, (), D>
    for AgentWorkspaceState
{
    fn request(
        state: &mut D,
        _client: &Client,
        _control: &CrownosAgentWorkspaceControlV1,
        request: crownos_agent_workspace_control_v1::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        use crownos_agent_workspace_control_v1::Request;

        let (request, identifier) = match request {
            Request::Watch { identifier } => (UserRequest::Watch, identifier),
            Request::TakeOver { identifier } => (UserRequest::TakeOver, identifier),
            Request::Resume { identifier } => (UserRequest::Resume, identifier),
            Request::Stop { identifier } => (UserRequest::Stop, identifier),
            _ => return,
        };
        state.agent_workspace_user_request(request, &identifier);
    }

    fn destroyed(
        state: &mut D,
        _client: ClientId,
        resource: &CrownosAgentWorkspaceControlV1,
        _data: &(),
    ) {
        state.agent_workspace_state().forget(resource);
    }
}
