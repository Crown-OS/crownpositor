//! The glow on the user's own screen while an agent acts on a window there.

use protocols::crownos_agent_workspace::AgentWorkspace;

use crate::state::State;

impl State {
    /// Glows the monitor that shows `window` in the agent's colour. An agent that acts on
    /// its own workspace's windows has its own glow already. A window on a workspace that is
    /// not on screen gives no glow.
    pub fn agent_acting_on(&mut self, owner: &AgentWorkspace, window: &str) {
        let Some(color) = self
            .agent_workspaces
            .position_of(owner)
            .map(|index| self.agent_workspaces.entries[index].color)
        else {
            return;
        };
        let Some(location) = self
            .wayland
            .foreign_toplevels
            .window(window)
            .and_then(|id| self.shell.location(id))
        else {
            return;
        };
        if self.is_agent_output(location.output) {
            return;
        }
        let Some(monitor) = self.shell.monitor_by_id_mut(location.output) else {
            return;
        };
        let shown =
            monitor.active().id() == location.workspace && monitor.watched_agent_output().is_none();
        if monitor.is_hidden() || !shown {
            return;
        }
        monitor.agent_acted(color);
        self.queue_redraw();
    }
}
