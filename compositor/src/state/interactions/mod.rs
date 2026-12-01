//! Version 3 of `crownos_context_v1`: what the user, an agent or a client did
//! through the compositor, and who did it.
//!
//! Most interactions are sent where they happen. Three are found once each
//! loop iteration, by comparison with the iteration before: a workspace
//! switch, a window that went away, and the cause of a focus change. Code
//! that moves focus or switches a workspace records how with
//! [`State::note_switch`] first.

mod action_detail;
mod clipboard;
mod launcher;
mod method;
mod switch_cause;

use std::collections::{HashMap, HashSet};

use protocols::crownos_context::{FocusCause, InteractionKind, InteractionOrigin};

pub use action_detail::action_detail;
pub use method::{CloseMethod, SwitchMethod};

use crate::{
    shell::tile::Tile,
    state::State,
    utils::id::{OutputId, WindowId, WorkspaceId},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cause {
    method: SwitchMethod,
    origin: InteractionOrigin,
}

pub struct Interactions {
    /// Who is behind the code that runs now.
    origin: InteractionOrigin,
    /// Who gave the last input to the user's seat.
    last_input_origin: InteractionOrigin,
    /// How focus or a workspace moves in this loop iteration.
    cause: Option<Cause>,
    close_requests: HashMap<WindowId, (CloseMethod, InteractionOrigin)>,
    windows: HashSet<WindowId>,
    /// Kept between iterations, so finding closed windows allocates nothing.
    previous_windows: HashSet<WindowId>,
    active_workspaces: HashMap<OutputId, WorkspaceId>,
}

impl Default for Interactions {
    fn default() -> Self {
        Self {
            origin: InteractionOrigin::User,
            last_input_origin: InteractionOrigin::User,
            cause: None,
            close_requests: HashMap::new(),
            windows: HashSet::new(),
            previous_windows: HashSet::new(),
            active_workspaces: HashMap::new(),
        }
    }
}

impl State {
    pub fn interaction_origin(&self) -> InteractionOrigin {
        self.windows.interactions.origin
    }

    /// The dock, the launcher and xdg-activation act on input of the user's
    /// seat, so they take the origin of its last input.
    pub fn last_input_origin(&self) -> InteractionOrigin {
        self.windows.interactions.last_input_origin
    }

    /// Runs `run` with `origin` behind it, for code that has no input event
    /// of its own: injected frames and requests of clients.
    pub fn with_origin<R>(
        &mut self,
        origin: InteractionOrigin,
        run: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let outer = std::mem::replace(&mut self.windows.interactions.origin, origin);
        let result = run(self);
        self.windows.interactions.origin = outer;
        result
    }

    pub(crate) fn note_input_origin(&mut self) {
        let interactions = &mut self.windows.interactions;
        interactions.last_input_origin = interactions.origin;
    }

    /// Records how focus or the active workspace is about to move, for the
    /// interactions found at the end of this loop iteration.
    pub fn note_switch(&mut self, method: SwitchMethod, origin: InteractionOrigin) {
        self.windows.interactions.cause = Some(Cause { method, origin });
    }

    /// Runs `run`, and records `method` from `origin` as the cause of the
    /// focus or workspace change that it makes. A run that changes neither
    /// keeps the cause of an earlier switch in this iteration, and a cause that
    /// the run records itself wins.
    pub(crate) fn run_as_switch(
        &mut self,
        method: SwitchMethod,
        origin: InteractionOrigin,
        run: impl FnOnce(&mut Self),
    ) {
        let before = self.focus_and_active_workspaces();
        let earlier = self.windows.interactions.cause.take();
        run(self);
        let recorded = self.windows.interactions.cause.take();
        let switched = self.focus_and_active_workspaces() != before;
        self.windows.interactions.cause =
            switch_cause::after_run(earlier, recorded, Cause { method, origin }, switched);
    }

    fn focus_and_active_workspaces(&self) -> (Option<WindowId>, Vec<WorkspaceId>) {
        (
            self.shell.focused_window_id(),
            self.shell
                .monitors()
                .iter()
                .map(|monitor| monitor.active().id())
                .collect(),
        )
    }

    /// An explicit switch to a window: recorded for the focus change it
    /// causes, and sent as `window_switched`.
    pub fn report_window_switch(&mut self, method: SwitchMethod, origin: InteractionOrigin) {
        self.note_switch(method, origin);
        self.send_interaction(InteractionKind::WindowSwitched, method.as_str(), origin);
    }

    pub fn report_window_move(&self, method: SwitchMethod, origin: InteractionOrigin) {
        self.send_interaction(
            InteractionKind::WindowMovedToWorkspace,
            method.as_str(),
            origin,
        );
    }

    /// Remembers what asked `id` to close, for the `window_closed` sent when
    /// it goes away.
    pub fn note_close_request(
        &mut self,
        id: WindowId,
        method: CloseMethod,
        origin: InteractionOrigin,
    ) {
        if self.wayland.context_state.is_bound() {
            self.windows
                .interactions
                .close_requests
                .insert(id, (method, origin));
        }
    }

    /// Sends one interaction to the context clients that may see it, with
    /// the detail left out while a sensitive window has focus.
    pub fn send_interaction(&self, kind: InteractionKind, detail: &str, origin: InteractionOrigin) {
        let detail = if self.focus_is_sensitive() {
            ""
        } else {
            detail
        };
        self.wayland.context_state.interaction(kind, detail, origin);
    }

    pub(crate) fn focus_is_sensitive(&self) -> bool {
        self.shell
            .focused_window_id()
            .is_some_and(|id| self.windows.is_sensitive(id))
    }

    /// Finds the workspace switches and the closed windows of this loop
    /// iteration, and hands the cause of a focus change to the next sync.
    pub(crate) fn report_interactions(&mut self) {
        if !self.wayland.context_state.is_bound() {
            self.forget_interactions();
            return;
        }
        let cause = self.windows.interactions.cause.take();
        let (detail, origin) = cause.map_or(("", InteractionOrigin::Client), |cause| {
            (cause.method.as_str(), cause.origin)
        });
        if self.workspace_switched() {
            self.send_interaction(InteractionKind::WorkspaceSwitched, detail, origin);
        }
        for (method, origin) in self.closed_windows() {
            self.send_interaction(InteractionKind::WindowClosed, method.as_str(), origin);
        }
        if cause.is_some() {
            let detail = if self.focus_is_sensitive() {
                ""
            } else {
                detail
            };
            self.wayland.context_state.set_focus_cause(FocusCause {
                detail: detail.to_owned(),
                origin,
            });
        }
    }

    /// Whether a monitor shows another workspace than in the last iteration.
    fn workspace_switched(&mut self) -> bool {
        let active = &mut self.windows.interactions.active_workspaces;
        let monitors = self.shell.monitors();
        active.retain(|output, _| monitors.iter().any(|monitor| monitor.id() == *output));
        let mut switched = false;
        for monitor in monitors {
            let before = active.insert(monitor.id(), monitor.active().id());
            switched |= before.is_some_and(|before| before != monitor.active().id());
        }
        switched
    }

    /// What asked each window that went away since the last iteration to
    /// close, or the client when nothing did.
    fn closed_windows(&mut self) -> Vec<(CloseMethod, InteractionOrigin)> {
        let interactions = &mut self.windows.interactions;
        std::mem::swap(
            &mut interactions.windows,
            &mut interactions.previous_windows,
        );
        interactions.windows.clear();
        interactions
            .windows
            .extend(self.shell.tiles().map(Tile::id));
        let closed = interactions
            .previous_windows
            .iter()
            .filter(|id| !interactions.windows.contains(id))
            .map(|gone| {
                interactions
                    .close_requests
                    .remove(gone)
                    .unwrap_or((CloseMethod::Client, InteractionOrigin::Client))
            })
            .collect();
        interactions
            .close_requests
            .retain(|id, _| interactions.windows.contains(id));
        closed
    }

    /// Nobody watches windows, so nothing of the last iterations stays to
    /// compare against when someone does again.
    pub(crate) fn forget_interactions(&mut self) {
        let interactions = &mut self.windows.interactions;
        interactions.cause = None;
        interactions.close_requests.clear();
        interactions.windows.clear();
        interactions.previous_windows.clear();
        interactions.active_workspaces.clear();
    }
}
