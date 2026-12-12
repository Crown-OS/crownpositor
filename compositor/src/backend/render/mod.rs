//! The graphics-API abstraction the KMS backend renders through.
//!
//! Two seams live here, deliberately small:
//!
//! * [`CrownRenderer`] binds a smithay renderer to the compositor's effect
//!   stack — which [`TileDecorator`] it drives and how its shaders are
//!   compiled. `rendering::output_elements` stays generic over any renderer;
//!   this trait is what a backend uses to get a matching decorator without
//!   naming a concrete type.
//! * [`CrownAllocator`] is where the EGL/Vulkan switch actually happens on
//!   smithay 0.7. Smithay ships a full GLES3 *renderer* but only a Vulkan
//!   *allocator* ([`VulkanAllocator`]) — there is no Vulkan `Renderer` yet. So
//!   "the Vulkan backend" means: scanout buffers allocated through Vulkan,
//!   exported as dmabufs, and drawn into by GLES3 via EGL import. Everything
//!   downstream (`DrmCompositor`, damage tracking, the scene graph) only ever
//!   sees `Allocator<Buffer = Dmabuf>`, so the day smithay grows a Vulkan
//!   renderer the swap happens behind these two seams and nowhere else.

use crate::{
    rendering::{decorate::TileDecorator, rounded::GlesDecorator},
    shaders::{
        agent_glow::AgentGlowShader, blur::BlurShaders, border::BorderShader,
        color::ColorConvertShader, flood::FloodShader, glazed::GlazedShader,
        lock_glyph::LockGlyphShader, rounded_corner::RoundedCornerShader, shadow::ShadowShader,
        sprite_blur::SpriteBlurShader, title_bar::TitleBarShader, warp::WarpShaders,
    },
};
pub use crownpositor_gpu::{
    CrownAllocator, DmabufExporter, GraphicsApi, KmsGpuManager, KmsRenderer, RenderInitError,
};
use smithay::backend::renderer::{ImportAll, ImportDma, ImportMem, Renderer, gles::GlesRenderer};

/// A renderer the compositor knows how to decorate windows with.
///
/// The supertraits are exactly what `rendering::output_elements` and the
/// dmabuf/shm import paths demand — nothing KMS- or winit-specific, so both
/// backends (and tests) can be generic over this.
/// `ImportMem` is here for the cursor: a themed shape is rasterised on the CPU,
/// so the renderer has to be able to take pixels from main memory, and the
/// element that draws it wants a `Send` texture handle.
pub trait CrownRenderer: Renderer + ImportAll + ImportDma + ImportMem + Sized
where
    Self::TextureId: Send + Clone + 'static,
{
    /// The effect stack this renderer supports. [`PassThrough`] for a
    /// renderer with no custom shaders. The lifetime is the frame's: a
    /// decorator borrows the per-output state its effects are cached in.
    ///
    /// [`PassThrough`]: crate::rendering::decorate::PassThrough
    type Decorator<'frame>: TileDecorator<Self>;

    /// Compiles this renderer's shader programs. Failure is *reported*, not
    /// fatal: effects degrade (square corners, no blur), windows still draw.
    fn compile_shaders(&mut self) -> Result<(), RenderInitError>;
}

impl CrownRenderer for GlesRenderer {
    type Decorator<'frame> = GlesDecorator<'frame>;

    fn compile_shaders(&mut self) -> Result<(), RenderInitError> {
        RoundedCornerShader::init(self).map_err(|err| RenderInitError::Shader(err.to_string()))?;
        ColorConvertShader::init(self).map_err(|err| RenderInitError::Shader(err.to_string()))?;
        BlurShaders::init(self).map_err(|err| RenderInitError::Shader(err.to_string()))?;
        BorderShader::init(self).map_err(|err| RenderInitError::Shader(err.to_string()))?;
        if let Err(error) = AgentGlowShader::init(self) {
            tracing::warn!(%error, "screens that agents control will not glow");
        }
        ShadowShader::init(self).map_err(|err| RenderInitError::Shader(err.to_string()))?;
        WarpShaders::init(self).map_err(|err| RenderInitError::Shader(err.to_string()))?;
        SpriteBlurShader::init(self).map_err(|err| RenderInitError::Shader(err.to_string()))?;
        LockGlyphShader::init(self).map_err(|err| RenderInitError::Shader(err.to_string()))?;
        FloodShader::init(self).map_err(|err| RenderInitError::Shader(err.to_string()))?;
        TitleBarShader::init(self).map_err(|err| RenderInitError::Shader(err.to_string()))?;
        GlazedShader::init(self).map_err(|err| RenderInitError::Shader(err.to_string()))
    }
}

impl<'render> CrownRenderer for KmsRenderer<'render> {
    type Decorator<'frame> = GlesDecorator<'frame>;

    fn compile_shaders(&mut self) -> Result<(), RenderInitError> {
        // The programs land in the GLES renderer's EGL user data, so they
        // persist per GPU, not per `MultiRenderer` instance.
        RoundedCornerShader::init(self.as_mut())
            .map_err(|err| RenderInitError::Shader(err.to_string()))?;
        ColorConvertShader::init(self.as_mut())
            .map_err(|err| RenderInitError::Shader(err.to_string()))?;
        BlurShaders::init(self.as_mut()).map_err(|err| RenderInitError::Shader(err.to_string()))?;
        BorderShader::init(self.as_mut())
            .map_err(|err| RenderInitError::Shader(err.to_string()))?;
        if let Err(error) = AgentGlowShader::init(self.as_mut()) {
            tracing::warn!(%error, "screens that agents control will not glow");
        }
        ShadowShader::init(self.as_mut())
            .map_err(|err| RenderInitError::Shader(err.to_string()))?;
        WarpShaders::init(self.as_mut()).map_err(|err| RenderInitError::Shader(err.to_string()))?;
        SpriteBlurShader::init(self.as_mut())
            .map_err(|err| RenderInitError::Shader(err.to_string()))?;
        LockGlyphShader::init(self.as_mut())
            .map_err(|err| RenderInitError::Shader(err.to_string()))?;
        FloodShader::init(self.as_mut()).map_err(|err| RenderInitError::Shader(err.to_string()))?;
        TitleBarShader::init(self.as_mut())
            .map_err(|err| RenderInitError::Shader(err.to_string()))?;
        GlazedShader::init(self.as_mut()).map_err(|err| RenderInitError::Shader(err.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rendering::decorate::PassThrough;

    /// Compile-time proof the seam holds: any `CrownRenderer` can drive the
    /// generic element builder with its own decorator.
    fn assert_renderable<R>()
    where
        R: CrownRenderer,
        R::TextureId: Send + Clone + 'static,
    {
        fn takes_decorator<R, D>()
        where
            R: Renderer + ImportAll,
            R::TextureId: Clone + 'static,
            D: TileDecorator<R>,
        {
        }
        takes_decorator::<R, R::Decorator<'static>>();
        // And the no-effect fallback always fits.
        takes_decorator::<R, PassThrough>();
    }

    #[test]
    fn gles_satisfies_the_renderer_seam() {
        assert_renderable::<GlesRenderer>();
    }
}
