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

use crownpositor_wayland::orphaned_popup::accept_commits_after_popup;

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
        accept_commits_after_popup::<State>(surface);
        drm_syncobj::hold_commits_until_ready(surface);
        commit_timing::render_timed_commits(surface);
    }

    fn commit(&mut self, surface: &WlSurface) {
        let committed = CommittedBuffer::of(surface);
        // A toplevel hidden with a null buffer unmaps while its last texture
        // is still alive, so the close animation can be drawn from it.
        xdg_shell::unmap_hidden_toplevel(self, surface, committed);
        self.keep_last_frame(surface);

        on_commit_buffer_handler::<Self>(surface);
        if let Some(icon) = self
            .input
            .cursor
            .drag_icon
            .as_mut()
            .filter(|icon| &icon.surface == surface)
        {
            icon.take_offset();
        }

        if !is_sync_subsurface(surface)
            && let Some(window) = self.shell.window_for_surface(&root_surface(surface))
        {
            window.on_commit();
        }

        xdg_shell::handle_commit(self, surface, committed);
        self.handle_layer_commit(surface);
        self.shell.advertise_output(surface);
        self.queue_redraw_for_surface(surface);
        self.damage_window_captures(surface);
    }

    fn destroyed(&mut self, _surface: &WlSurface) {}
}

impl State {
    /// Keeps the texture a window shows now, before a new buffer of this
    /// commit replaces it. A client that exits, or drops its buffers before
    /// it destroys the toplevel, still gets a close drawn from this frame.
    /// Smithay imports a buffer only when it is drawn and drops the texture
    /// when the next buffer is committed, so after the buffer handler the
    /// texture is gone.
    fn keep_last_frame(&mut self, surface: &WlSurface) {
        let root = root_surface(surface);
        let Some(id) = self.shell.window_id(&root) else {
            return;
        };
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
                        .map(|frame| {
                            crate::rendering::snapshot::Snapshot::from_texture(frame)
                                .store(renderer)
                        })
                })
            })
            .flatten();
        if let Some(frame) = frame {
            self.shell.note_frame(id, frame);
        }
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}
