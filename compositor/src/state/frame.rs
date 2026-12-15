//! One dispatch cycle, after calloop has drained pending events.
use super::State;
use crate::backend;

impl State {
    pub(crate) fn finish_dispatch(&mut self) {
        self.refresh_scene();
        // Frames queued during dispatch render here, after the burst of
        // events that requested them has been fully drained.
        backend::kms::redraw_queued_outputs(self);
        backend::render_offscreen(self);
        // After rendering, so springs that landed this frame are seen.
        self.refresh_surface_visibility();
        self.refresh_app_icons();
        let _ = self.common.display_handle.flush_clients();
    }

    fn refresh_scene(&mut self) {
        self.shell.refresh();
        self.refresh_pointer_bounds();
        // Both the renderer and the hit test read the menu geometry, so it
        // is settled before either of them runs.
        self.layout_menus();
        // A layer surface that maps, changes its keyboard interactivity or
        // goes away moves focus with no input event to hang the decision
        // off, so the reconcile belongs here rather than at every mutation.
        self.update_keyboard_focus();
        self.update_pointer_focus();
        self.refresh_idle_inhibit();
        self.refresh_performance_hold();
        self.confirm_session_lock();
        self.refresh_lock_screen();
        self.shell.popups.cleanup();
        self.refresh_foreign_toplevels();
        self.refresh_ext_workspaces();
        self.refresh_workspace_mode();
        self.refresh_output_info();
        self.apply_software_dim();
        self.refresh_preferred_descriptions();
        // Windows that moved or closed during dispatch, by any request or event.
        self.reconcile_driven_seats();
        self.reconcile_agent_workspaces();
        self.sync_window_directory();
        self.refresh_virtual_output_titles();
    }
}
