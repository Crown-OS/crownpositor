//! The picture a client's drag carries under the pointer, drawn by the
//! compositor so it follows the pointer over every surface. The pointer holds
//! it at the point the client grabbed it.

use smithay::{
    backend::renderer::{ImportAll, Renderer, element::Kind},
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Scale},
    wayland::compositor::{SurfaceAttributes, with_states},
};

use crate::rendering::{
    cursor::Cursor,
    surface_tree::{SurfaceElement, surface_elements},
};

/// A drag's icon surface. Its origin tracks the pointer; the client holds the
/// icon at the grab point with its buffer offset (`wl_surface.offset`).
pub struct DragIcon {
    pub surface: WlSurface,
}

impl DragIcon {
    pub fn new(surface: WlSurface) -> Self {
        Self { surface }
    }

    /// The buffer offset the client asked for, which places the grab point
    /// under the pointer.
    fn offset(&self) -> Point<f64, Logical> {
        with_states(&self.surface, |states| {
            states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .buffer_delta
                .map(|delta| delta.to_f64())
                .unwrap_or_default()
        })
    }
}

impl Cursor {
    /// Pushes the drag icon, held under the hand at `local`.
    pub(super) fn render_drag_icon<R, E>(
        &self,
        elements: &mut Vec<E>,
        renderer: &mut R,
        local: Point<f64, Logical>,
        scale: Scale<f64>,
    ) where
        R: Renderer + ImportAll,
        R::TextureId: Send + Clone + 'static,
        E: From<SurfaceElement<R>>,
    {
        let Some(icon) = &self.drag_icon else {
            return;
        };
        let location = (local + icon.offset()).to_physical_precise_round(scale);
        let surfaces = surface_elements(
            renderer,
            &icon.surface,
            location,
            scale,
            1.0,
            Kind::Unspecified,
        );
        elements.extend(surfaces.into_iter().map(E::from));
    }
}
