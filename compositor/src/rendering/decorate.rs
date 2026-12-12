//! The seam between "what to draw" and "what this renderer can do to it".
//!
//! `rendering` must not know about any particular renderer: a backend added
//! later brings its own, and rounding corners with a GLES texture-program
//! override is not something every renderer can do. So a backend supplies a
//! decorator, and gets whatever effects its renderer supports — [`PassThrough`]
//! if none.

use crate::rendering::{
    blur::{Glass, GlassKind},
    color::ColorConversions,
    decoration::{Border, TitleBarParams},
    snapshot::SnapshotElement,
    surface_tree::TransformedSurface,
    warp::{ResizeBlurRequest, WarpRequest},
};

use smithay::{
    backend::renderer::{
        ImportAll, Renderer,
        element::{
            Element, Id, RenderElement, memory::MemoryRenderBufferRenderElement,
            utils::CropRenderElement,
        },
    },
    utils::{Physical, Rectangle, Scale},
};

/// A tile's surfaces, scaled to the size they are drawn at and clipped to the
/// window's animated rect.
///
/// The rescale is what lets the same element — and so the same decorator, the
/// same shaders and the same damage tracking — draw a window both at its own
/// size on the desktop and shrunk into an overview thumbnail. On the desktop
/// the factor is 1.0, which the wrapper resolves to a no-op.
pub type Cropped<R> = CropRenderElement<TransformedSurface<R>>;

pub use crownpositor_effects::rendering::decorate::{
    Backdrop, Flood, Glaze, GlyphDraw, GlyphGlass, Outline, Shadow,
};
/// What [`TileDecorator::glaze`] makes of a surface.
#[derive(Debug)]
pub enum Glazing<E> {
    /// Laid on its glass: the surface, drawn where it stood, and the backdrop
    /// that lifts its glass, to be placed where the glass would have stood.
    Glazed { surface: E, lift: Option<E> },
    /// Decorated as [`TileDecorator::decorate`] does, its glass to be drawn
    /// under it the old way.
    Decorated(Option<E>),
}

/// The lock's background, or one surface of it, flooding out over the
/// desktop.
pub enum Flooding<R: Renderer + ImportAll> {
    Surface(Cropped<R>),
    Picture(MemoryRenderBufferRenderElement<R>),
}

/// Applies a backend's per-window effects to a tile.
pub trait TileDecorator<R>
where
    R: Renderer + ImportAll,
{
    /// What the decorated element becomes. `Cropped<R>` for a decorator that
    /// adds nothing.
    type Element: RenderElement<R>;

    /// `None` drops the element. Returning the input undecorated is the right
    /// answer when an effect is unavailable — square corners beat no window.
    /// `shape` is the window the element belongs to, output-local: the rect
    /// its corners are cut from, whatever part of it this one surface covers.
    fn decorate(
        &mut self,
        renderer: &mut R,
        element: Cropped<R>,
        shape: Rectangle<i32, Physical>,
        radius: [f32; 4],
    ) -> Option<Self::Element>;

    /// A closed window's last frame, rounded like the live window was. `None`
    /// — the default — lets it vanish, which is what a renderer that cannot
    /// keep a texture of its own offers.
    fn resolve_snapshot(
        &self,
        _renderer: &mut R,
        _handle: &crownpositor_shell::snapshot::SnapshotHandle,
    ) -> Option<crate::rendering::snapshot::Snapshot> {
        None
    }

    fn snapshot(
        &mut self,
        renderer: &mut R,
        element: SnapshotElement,
        shape: Rectangle<i32, Physical>,
        radius: [f32; 4],
    ) -> Option<Self::Element> {
        let _ = (renderer, element, shape, radius);
        None
    }

    /// A window bent on the GPU — poured into its icon or dissolved to dust.
    /// `None` — the default — makes the caller draw the flat morph, or let a
    /// dissolving window go.
    fn warp(&mut self, renderer: &mut R, request: WarpRequest<'_, '_>) -> Option<Self::Element> {
        let _ = (renderer, request);
        None
    }

    /// A window's content frosted while it changes size. `None` — the
    /// default — draws it sharp.
    fn resize_blur(
        &mut self,
        renderer: &mut R,
        request: ResizeBlurRequest<'_>,
    ) -> Option<Self::Element> {
        let _ = (renderer, request);
        None
    }

    /// A surface composited over its own glass and cut with it by one edge,
    /// as a client that speaks `composited_blur` paints for. The default — and
    /// the answer of a decorator that cannot — decorates it the old way.
    fn glaze(
        &mut self,
        renderer: &mut R,
        element: Cropped<R>,
        shape: Rectangle<i32, Physical>,
        radius: [f32; 4],
        glaze: Glaze,
    ) -> Glazing<Self::Element> {
        let _ = glaze;
        Glazing::Decorated(self.decorate(renderer, element, shape, radius))
    }

    /// One rectangle of the blurred glass drawn *behind* a surface that
    /// committed a blur region. `None` — the default, and the only answer a
    /// decorator without a blur pipeline has — simply leaves the surface
    /// without the effect.
    fn backdrop(&mut self, renderer: &mut R, backdrop: Backdrop) -> Option<Self::Element> {
        let _ = (renderer, backdrop);
        None
    }

    /// One blurred silhouette cast under a surface that asked for a shadow.
    /// `None` — the default — leaves the surface without one.
    fn shadow(&mut self, renderer: &mut R, shadow: Shadow) -> Option<Self::Element> {
        let _ = (renderer, shadow);
        None
    }

    /// A floating window's titlebar: its tint, its highlight and its three
    /// controls, generated from geometry in one pass. `None` — the default —
    /// leaves the window undecorated, which is what a renderer with no custom
    /// shaders can offer.
    fn title_bar(&mut self, renderer: &mut R, params: TitleBarParams) -> Option<Self::Element> {
        let _ = (renderer, params);
        None
    }

    /// The hairline ring around a floating window. `None` — the default —
    /// leaves it without one.
    fn border(&mut self, renderer: &mut R, border: Border) -> Option<Self::Element> {
        let _ = (renderer, border);
        None
    }

    fn wave(
        &mut self,
        _renderer: &mut R,
        _request: crownpositor_effects::rendering::wave::WaveRequest,
    ) -> Option<Self::Element> {
        None
    }

    /// The edge glow of a screen an agent controls. `None` — the default — leaves the screen
    /// without one.
    fn agent_glow(
        &mut self,
        renderer: &mut R,
        glow: crate::rendering::decoration::GlowRequest,
    ) -> Option<Self::Element> {
        let _ = (renderer, glow);
        None
    }

    /// A compositor-drawn sprite blurred by `radius` texels. `None` — the
    /// default — lets the caller draw it sharp.
    fn blurred_sprite(
        &mut self,
        renderer: &mut R,
        sprite: MemoryRenderBufferRenderElement<R>,
        radius: f32,
    ) -> Option<Self::Element> {
        let _ = (renderer, sprite, radius);
        None
    }

    /// A lock-screen clock glyph drawn as `glyph` says. `None` — the default —
    /// lets the caller draw it flat.
    fn lock_glyph(
        &mut self,
        renderer: &mut R,
        sprite: MemoryRenderBufferRenderElement<R>,
        glyph: GlyphDraw,
    ) -> Option<Self::Element> {
        let _ = (renderer, sprite, glyph);
        None
    }

    /// The lock's background as far as it has flooded. `Err` — the default —
    /// hands the piece back to be drawn whole, covering the desktop.
    #[allow(
        clippy::result_large_err,
        reason = "the piece comes back as it went in"
    )]
    fn flood(
        &mut self,
        renderer: &mut R,
        piece: Flooding<R>,
        flood: Flood,
    ) -> Result<Self::Element, Flooding<R>> {
        let _ = (renderer, flood);
        Err(piece)
    }

    /// The surfaces whose image description this frame has to convert into
    /// the output's encoding. Ignored — the default — by a decorator that
    /// cannot convert, which then draws them as undescribed.
    fn convert_colors(&mut self, conversions: ColorConversions) {
        let _ = conversions;
    }

    /// Whether the surface drawn as `id` is converted, so it must be
    /// decorated rather than handed to a plane as it is.
    fn converts_color(&self, id: &Id) -> bool {
        let _ = id;
        false
    }

    /// The material this decorator makes the compositor's own glass out of —
    /// window frames, menus, snap previews — at one output's scale. A surface
    /// that asked for its own through `crownos_background_effects` gets that
    /// instead, and never goes through here.
    fn glass(&self, scale: f64, kind: GlassKind) -> Glass {
        let _ = (scale, kind);
        Glass::default()
    }

    /// How strongly to blur glass shown at `shrink` of its size, so a
    /// thumbnail's glass is the desktop's blurred that much less.
    fn blur_strength_for(&self, shrink: f64) -> f32 {
        let _ = shrink;
        1.0
    }

    /// How strongly to blur glass to stand in for a gaussian of `sigma`
    /// physical pixels, as far as the blur reaches.
    fn blur_strength_for_sigma(&self, sigma: f32) -> f32 {
        let _ = sigma;
        1.0
    }

    /// Identifies the settings this decorator would draw backdrops with,
    /// changing whenever one of them does.
    ///
    /// `None` — the default — means it draws none this frame, and the caller
    /// can skip working out where backdrops would go at all.
    fn blur_fingerprint(&self) -> Option<u64> {
        None
    }
}

/// Surfaces nothing clips or rounds — popups, square panels — decorated anyway,
/// at zero radius and cropped to nothing but themselves: whatever the
/// decorator does to the pixels it samples, such as resampling a buffer drawn
/// at another size, they get as windows do.
pub fn unclipped<R, D>(
    renderer: &mut R,
    decorator: &mut D,
    surfaces: impl IntoIterator<Item = TransformedSurface<R>>,
    scale: Scale<f64>,
) -> Vec<D::Element>
where
    R: Renderer + ImportAll,
    R::TextureId: Clone + 'static,
    D: TileDecorator<R>,
{
    surfaces
        .into_iter()
        .filter_map(|surface| unclipped_one(renderer, decorator, surface, scale))
        .collect()
}

/// One surface as [`unclipped`] decorates it.
pub fn unclipped_one<R, D>(
    renderer: &mut R,
    decorator: &mut D,
    surface: TransformedSurface<R>,
    scale: Scale<f64>,
) -> Option<D::Element>
where
    R: Renderer + ImportAll,
    R::TextureId: Clone + 'static,
    D: TileDecorator<R>,
{
    let geometry = surface.geometry(scale);
    let cropped = CropRenderElement::from_element(surface, scale, geometry)?;
    decorator.decorate(renderer, cropped, geometry, [0.0; 4])
}

#[cfg(test)]
/// Draws windows as they are. What a renderer without custom shaders uses.
#[derive(Debug, Default, Clone, Copy)]
pub struct PassThrough;

#[cfg(test)]
impl<R> TileDecorator<R> for PassThrough
where
    R: Renderer + ImportAll,
    R::TextureId: Clone + 'static,
{
    type Element = Cropped<R>;

    fn decorate(
        &mut self,
        _renderer: &mut R,
        element: Cropped<R>,
        _shape: Rectangle<i32, Physical>,
        _radius: [f32; 4],
    ) -> Option<Self::Element> {
        Some(element)
    }
}

#[cfg(test)]
mod tests {
    use smithay::backend::renderer::gles::GlesRenderer;

    use super::*;
    use crate::rendering::{element::CrownElement, rounded::GlesDecorator};

    /// Compile-time proof that the seam takes more than one decorator.
    ///
    /// If a future backend's decorator does not fit, this stops compiling — which
    /// is the point: the claim is that `rendering` needs no changes to gain one.
    fn assert_usable<R, D>()
    where
        R: Renderer + ImportAll,
        R::TextureId: Clone + 'static,
        D: TileDecorator<R>,
    {
    }

    #[test]
    fn both_decorators_satisfy_the_seam() {
        assert_usable::<GlesRenderer, PassThrough>();
        assert_usable::<GlesRenderer, GlesDecorator<'static>>();
    }

    #[test]
    fn a_scene_graph_exists_for_each() {
        // The element enum has to accept both decorated tile types.
        fn accepts<R, D>(_: Vec<CrownElement<R, D::Element>>)
        where
            R: Renderer + ImportAll,
            D: TileDecorator<R>,
        {
        }
        accepts::<GlesRenderer, PassThrough>(Vec::new());
        accepts::<GlesRenderer, GlesDecorator<'static>>(Vec::new());
    }
}
