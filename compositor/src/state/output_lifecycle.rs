//! The two doors an output passes through at State level. Each backend builds
//! the output with `Shell::add_output` and records it, then calls
//! `output_added`; each removal, whatever its cause, goes through
//! `output_removed`. Both bring the settings, the head list and the lock
//! screen up to date with the outputs there are now, and give the keyboard
//! back to the window that held it before the change.

use smithay::output::Output;

use crate::{
    backend::present::send_last_frame_callbacks,
    shell::{identity::OfflineHead, monitor::output_id},
    state::State,
};

impl State {
    /// Everything that follows an output the backend has just recorded.
    pub fn output_added(&mut self, output: &Output) {
        self.track_output_brightness(output);
        self.sync_offline_heads();
        self.apply_output_settings();
        self.refresh_output_heads();
        self.lock_outputs_changed();
        self.check_clamshell();
        self.shell.hand_keyboard_back();
        self.map_windows_without_monitor();
        self.reconcile_agent_workspaces();
        self.queue_redraw();
        tracing::debug!(output = output.name(), "output added");
    }

    /// Takes an output out of the desktop: its captures end, its windows go
    /// to a survivor, and clients see the head list change.
    pub fn output_removed(&mut self, output: &Output) {
        send_last_frame_callbacks(&self.shell, output, self.common.start_time.elapsed());
        self.capture.output_removed(output);
        self.wayland.workspace_mode_state.output_removed(output);
        self.wayland.output_info_state.output_removed(output);
        self.wayland.output_brightness_state.output_removed(output);
        self.brightness.forget(output_id(output));
        self.shell.session_lock.output_removed(output);
        self.shell
            .lock_screen
            .output_removed(output, output_id(output));
        self.agent_output_leaving(output);
        self.shell
            .remove_output(&self.common.display_handle, output);
        self.sync_offline_heads();
        self.apply_output_settings();
        self.refresh_output_heads();
        self.lock_outputs_changed();
        self.confirm_session_lock();
        self.check_clamshell();
        self.shell.hand_keyboard_back();
        // A paused workspace may have moved with the monitor, and a monitor that watched an
        // agent took its view with it.
        self.reconcile_agent_workspaces();
        self.queue_redraw();
        tracing::debug!(output = output.name(), "output removed");
    }

    /// Tells the shell which heads are connected but switched off, so a twin
    /// of one gives up its EDID identity too.
    pub fn sync_offline_heads(&mut self) {
        let heads = self
            .backend
            .disabled_heads()
            .iter()
            .map(|head| OfflineHead::new(&head.name, &head.identity, head.kind))
            .collect();
        self.shell.set_offline_heads(heads);
    }
}
