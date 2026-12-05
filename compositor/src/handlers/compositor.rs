use smithay::{
    backend::renderer::{
        Renderer,
        utils::{RendererSurfaceStateUserData, on_commit_buffer_handler},
    },
    reexports::wayland_server::{
        Client,
        protocol::{wl_buffer::WlBuffer, wl_surface::WlSurface},
    },
    wayland::{
        buffer::BufferHandler,
        compositor::{
            CompositorClientState, CompositorHandler, CompositorState, is_sync_subsurface,
            with_states,
        },
    },
};

use crate::{
    handlers::{
        commit_timing, committed_buffer::CommittedBuffer, drm_syncobj, layer_shell, xdg_shell,
    },
    state::{ClientState, State},
    utils::surface::root_surface,
};

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.wayland.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client
            .get_data::<ClientState>()
            .expect("unknown client data type")
            .compositor_client_state
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        layer_shell::shield_orphaned_layer_state(surface);
        drm_syncobj::hold_commits_until_ready(surface);
        commit_timing::render_timed_commits(surface);
    }

    fn commit(&mut self, surface: &WlSurface) {
        let committed = CommittedBuffer::of(surface);
        // A toplevel hidden with a null buffer unmaps while its last texture
        // is still alive, so the close animation can be drawn from it.
        xdg_shell::unmap_hidden_toplevel(self, surface, committed);

        on_commit_buffer_handler::<Self>(surface);

        if !is_sync_subsurface(surface)
            && let Some(window) = self.shell.window_for_surface(&root_surface(surface))
        {
            window.on_commit();
        }

        // Keep every mapped window's last imported texture: a client that
        // exits, or drops its buffers before destroying the toplevel, still
        // gets a close drawn from this frame.
        let root = root_surface(surface);
        if let Some(id) = self.shell.window_id(&root) {
            let frame = self
                .backend
                .with_gles(|renderer| {
                    with_states(&root, |states| {
                        states
                            .data_map
                            .get::<RendererSurfaceStateUserData>()?
                            .lock()
                            .ok()?
                            .texture(renderer.context_id())
                            .cloned()
                    })
                })
                .flatten();
            if let Some(frame) = frame {
                self.shell.note_frame(id, frame);
            }
        }

        xdg_shell::handle_commit(self, surface, committed);
        self.handle_layer_commit(surface);
        self.shell.advertise_output(surface);
        self.queue_redraw_for_surface(surface);
        self.damage_window_captures(surface);
    }

    fn destroyed(&mut self, _surface: &WlSurface) {}
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}
