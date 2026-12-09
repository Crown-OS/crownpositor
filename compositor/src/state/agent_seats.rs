//! The seats behind `crownos_agent_cursor_v1`: one pointer and keyboard per
//! agent, confined to the output of its agent workspace (or the shared
//! `HEADLESS-1` for version 1 clients), drawn as a named cursor. How a seat is
//! driven is [`crate::state::driven_seat`]'s.

use protocols::crownos_agent_cursor::{AgentCursor, CreateCursorError, CursorFrame, RevokeReason};
use smithay::utils::SERIAL_COUNTER;

use crate::{
    rendering::{cursor::AgentOverlay, decoration::label::Label},
    state::{
        State,
        agent_workspaces::palette,
        driven_seat::{Confinement, DrivenSeat},
    },
    utils::id::OutputId,
};

const AUDIT: &str = "crownpositor::audit::agent_cursor";
/// More agents than this share a desktop badly whatever the compositor does.
const MAX_AGENTS: usize = 8;
const LIGHT_INK: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
const DARK_INK: [f32; 4] = [0.016, 0.016, 0.016, 1.0];

pub struct AgentSeat {
    cursor: AgentCursor,
    driven: DrivenSeat,
    name: String,
    /// The agent workspace's output; `None` for the shared `HEADLESS-1`.
    output: Option<OutputId>,
}

#[derive(Default)]
pub struct AgentSeats {
    seats: Vec<AgentSeat>,
    created: u32,
}

impl AgentSeats {
    fn index_of(&self, cursor: &AgentCursor) -> Option<usize> {
        self.seats.iter().position(|seat| seat.cursor == *cursor)
    }

    pub fn is_empty(&self) -> bool {
        self.seats.is_empty()
    }
}

impl State {
    pub fn create_agent_seat(
        &mut self,
        cursor: AgentCursor,
        name: &str,
        color: u32,
        output: Option<OutputId>,
    ) -> Result<String, CreateCursorError> {
        if self.agent_seats.seats.len() >= MAX_AGENTS {
            return Err(CreateCursorError::TooMany);
        }
        if self.shell.is_locked() {
            return Err(CreateCursorError::Refused);
        }
        let output = match output {
            Some(output) => Some(output),
            None => {
                self.headless_location().ok_or(CreateCursorError::Refused)?;
                None
            }
        };
        let confinement = self
            .agent_confinement(output)
            .ok_or(CreateCursorError::Refused)?;
        self.agent_seats.created += 1;
        let seat_name = format!("agent-{}", self.agent_seats.created);
        let driven = self
            .new_driven_seat(&seat_name, confinement)
            .ok_or(CreateCursorError::Refused)?;
        let labels = self.agent_labels(name, color);
        self.input
            .cursor
            .agents
            .push(AgentOverlay::new(driven.position, output, color, labels));
        self.agent_seats.seats.push(AgentSeat {
            cursor,
            driven,
            name: name.to_owned(),
            output,
        });
        tracing::info!(target: AUDIT, agent = name, seat = %seat_name, "agent cursor created");
        self.queue_redraw();
        Ok(seat_name)
    }

    /// The agent's name rasterised at every output's scale.
    fn agent_labels(&mut self, name: &str, color: u32) -> Vec<(f64, Label)> {
        let ink = if palette::wants_dark_ink(color) {
            DARK_INK
        } else {
            LIGHT_INK
        };
        let scales: Vec<f64> = self
            .shell
            .monitors()
            .iter()
            .map(|monitor| monitor.output().current_scale().fractional_scale())
            .collect();
        scales
            .into_iter()
            .filter_map(|scale| {
                self.text
                    .label(name, scale, ink, true)
                    .cloned()
                    .map(|label| (scale, label))
            })
            .collect()
    }

    fn agent_confinement(&self, output: Option<OutputId>) -> Option<Confinement> {
        let monitor = match output {
            Some(output) => self.shell.monitor_by_id(output)?,
            None => self
                .shell
                .monitor(self.virtual_outputs.compositor_owned()?)?,
        };
        Some(Confinement {
            output: monitor.id(),
            bounds: monitor.geometry(),
        })
    }

    pub fn apply_agent_frame(&mut self, cursor: &AgentCursor, frame: CursorFrame) {
        let Some(index) = self.agent_seats.index_of(cursor) else {
            return;
        };
        let Some(confinement) = self.agent_confinement(self.agent_seats.seats[index].output) else {
            return;
        };
        let mut agent = self.agent_seats.seats.remove(index);
        let focus = agent.driven.focus;
        // Requests dispatched before this frame may have moved the focused window away.
        self.confine_driven_focus(&mut agent.driven, Some(confinement.output));
        self.drive_seat(&mut agent.driven, frame, confinement);
        if let Some(overlay) = self.input.cursor.agents.get_mut(index) {
            overlay.position = agent.driven.position;
        }
        if agent.driven.focus != focus {
            self.announce_agent_focus(&agent);
        }
        self.agent_seats.seats.insert(index, agent);
    }

    fn announce_agent_focus(&self, agent: &AgentSeat) {
        let identifier = agent
            .driven
            .focus
            .and_then(|id| self.wayland.foreign_toplevels.identifier(id))
            .unwrap_or_default();
        agent.cursor.focus_changed(&identifier);
    }

    pub fn focus_agent_window(&mut self, cursor: &AgentCursor, identifier: &str) {
        let Some(index) = self.agent_seats.index_of(cursor) else {
            return;
        };
        let Some(id) = self.wayland.foreign_toplevels.window(identifier) else {
            return;
        };
        let Some(confinement) = self.agent_confinement(self.agent_seats.seats[index].output) else {
            return;
        };
        let mut agent = self.agent_seats.seats.remove(index);
        if let Some(keyboard) = agent.driven.seat.get_keyboard() {
            let focus = agent.driven.focus;
            self.confine_driven_focus(&mut agent.driven, Some(confinement.output));
            let serial = SERIAL_COUNTER.next_serial();
            self.focus_driven_seat(&mut agent.driven, &keyboard, id, serial, confinement);
            if agent.driven.focus != focus {
                self.announce_agent_focus(&agent);
            }
        }
        self.agent_seats.seats.insert(index, agent);
    }

    /// Releases whatever the agent held, drops its focus and takes its seat
    /// away.
    pub fn destroy_agent_seat(&mut self, cursor: &AgentCursor) {
        let Some(index) = self.agent_seats.index_of(cursor) else {
            return;
        };
        let mut removed = self.agent_seats.seats.remove(index);
        self.release_driven_seat(&mut removed.driven);
        if index < self.input.cursor.agents.len() {
            self.input.cursor.agents.remove(index);
        }
        tracing::info!(target: AUDIT, agent = removed.name, "agent cursor destroyed");
    }

    /// Takes every agent's seat away, as the user's shortcut and a session
    /// lock do.
    pub fn revoke_agents(&mut self, reason: RevokeReason) {
        self.revoke_agents_of(|_| true, reason);
    }

    /// Takes away the seats of the agents whose client `revoked` selects.
    pub fn revoke_agents_of(
        &mut self,
        revoked: impl FnMut(&wayland_server::Client) -> bool,
        reason: RevokeReason,
    ) {
        let cursors = self
            .wayland
            .agent_cursor_state
            .revoke_where(revoked, reason);
        for cursor in &cursors {
            self.destroy_agent_seat(cursor);
        }
    }

    /// Takes away the seats of the agents that work on `output`, as a takeover does.
    pub fn revoke_agent_seats_on(&mut self, output: OutputId, reason: RevokeReason) {
        let seats = &self.agent_seats.seats;
        let cursors = self.wayland.agent_cursor_state.revoke_cursors(
            |cursor| {
                seats
                    .iter()
                    .any(|seat| seat.cursor == *cursor && seat.output == Some(output))
            },
            reason,
        );
        for cursor in &cursors {
            self.destroy_agent_seat(cursor);
        }
    }

    /// Takes each driven seat's focus off a window that left the seat's output or closed,
    /// once the requests and events of a dispatch are all in.
    pub fn reconcile_driven_seats(&mut self) {
        for index in 0..self.agent_seats.seats.len() {
            let seat = &self.agent_seats.seats[index];
            let output = self
                .agent_confinement(seat.output)
                .map(|confinement| confinement.output);
            let escaped = self.driven_focus_escaped(&seat.driven, output);
            if !escaped.any() {
                continue;
            }
            let mut agent = self.agent_seats.seats.remove(index);
            let focus = agent.driven.focus;
            self.drop_escaped_driven_focus(&mut agent.driven, escaped);
            if agent.driven.focus != focus {
                self.announce_agent_focus(&agent);
            }
            self.agent_seats.seats.insert(index, agent);
        }
        self.reconcile_guest_seats();
    }

    /// A locked session has no agents at work in it.
    pub fn revoke_agents_if_locked(&mut self) {
        if self.shell.is_locked() && !self.agent_seats.is_empty() {
            self.revoke_agents(RevokeReason::Locked);
        }
    }
}
