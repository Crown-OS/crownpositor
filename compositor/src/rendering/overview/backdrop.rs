//! Blur and dim the desktop as SpaceControl zooms out.

use smithay::{
    backend::renderer::{ImportAll, ImportMem, Renderer},
    utils::Rectangle,
    wayland::shell::wlr_layer::Layer,
};

use crate::{
    rendering::{decorate::TileDecorator, layer_elements, painter::Painter},
    shell::monitor::Monitor,
};

impl<R, D> Painter<'_, '_, R, D>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + 'static,
    D: TileDecorator<R>,
{
    pub(super) fn backdrop(&mut self, monitor: &Monitor) {
        let space = monitor.spacecontrol();
        let overview = space.overview();
        let output = self.physical(Rectangle::from_size(monitor.geometry().size).to_f64());

        self.frost(
            space.ids().backdrop.clone(),
            output,
            overview.blur(),
            overview.dim(),
        );

        layer_elements(
            self.elements,
            monitor,
            self.renderer,
            self.decorator,
            self.scale,
            &[Layer::Bottom, Layer::Background],
        );
    }
}
