//! What a commit did to a surface's buffer.
//!
//! `on_commit_buffer_handler` consumes the buffer assignment of the commit,
//! so read it with [`CommittedBuffer::of`] before that handler runs.

use smithay::{
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    wayland::compositor::{BufferAssignment, SurfaceAttributes, with_states},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommittedBuffer {
    /// The commit attached a new buffer.
    Attached,
    /// The commit attached a null buffer: the client unmaps the surface.
    Removed,
    /// The commit did not attach a buffer.
    Kept,
}

impl CommittedBuffer {
    pub fn of(surface: &WlSurface) -> Self {
        with_states(surface, |states| {
            match states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .buffer
            {
                Some(BufferAssignment::NewBuffer(_)) => Self::Attached,
                Some(BufferAssignment::Removed) => Self::Removed,
                None => Self::Kept,
            }
        })
    }
}
