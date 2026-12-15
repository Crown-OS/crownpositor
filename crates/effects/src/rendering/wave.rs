//! Sample the live scene at the wave's position in the render stack. Only
//! the moving band and its afterglow replace pixels from the original frame.
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Offscreen, Texture,
            element::{Element, Id, Kind, RenderElement, UnderlyingStorage},
            gles::{GlesError, GlesFrame, GlesRenderer, GlesTexProgram, GlesTexture, Uniform, ffi},
            utils::{CommitCounter, DamageSet, OpaqueRegions},
        },
    },
    utils::{
        Buffer as BufferCoords, Physical, Point, Rectangle, Scale, Size, Transform,
        user_data::UserDataMap,
    },
};

use crate::{
    rendering::{framebuffer::FramebufferSpace, gles::GlesBacked},
    shaders::wave::WaveShader,
};

#[derive(Debug)]
pub struct WaveRequest {
    pub area: Rectangle<i32, Physical>,
    pub origin: Point<i32, Physical>,
    pub progress: f32,
    pub accent: Option<u32>,
}

/// One half-resolution scratch texture per output, shared by successive
/// draws on the same renderer. Each draw takes its own snapshot.
#[derive(Debug, Default)]
pub struct WaveCanvas {
    texture: Option<GlesTexture>,
    used: bool,
}

impl WaveCanvas {
    pub fn begin_frame(&mut self) {
        if !std::mem::take(&mut self.used) {
            self.texture = None;
        }
    }

    pub fn prepare(
        &mut self,
        renderer: &mut GlesRenderer,
        request: WaveRequest,
    ) -> Option<DistortionWave> {
        let area = request.area;
        if area.is_empty() || !(0.0..1.0).contains(&request.progress) {
            return None;
        }
        let program = WaveShader::get(renderer)?;
        let size = Size::<i32, BufferCoords>::from(((area.size.w + 1) / 2, (area.size.h + 1) / 2));
        if self.texture.as_ref().is_none_or(|tex| tex.size() != size) {
            self.texture = renderer.create_buffer(Fourcc::Abgr8888, size).ok();
        }
        self.used = true;
        Some(DistortionWave {
            id: Id::new(),
            program,
            request,
            texture: self.texture.clone()?,
        })
    }
}

#[derive(Debug)]
pub struct DistortionWave {
    id: Id,
    program: GlesTexProgram,
    request: WaveRequest,
    texture: GlesTexture,
}

impl DistortionWave {
    fn draw_gles(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        let space = FramebufferSpace::current(frame)?;
        let viewport = space.viewport();
        if space.rect(dst) != Rectangle::from_size(viewport) {
            return Ok(());
        }
        let size = self.texture.size();
        // SAFETY: the shader is installed only on contexts supporting blits.
        // Attach the scratch texture only for this copy, restoring both
        // bindings and scissoring before Smithay draws the texture.
        let copied = frame.with_context(|gl| unsafe {
            let (mut read, mut draw, mut scratch) = (0, 0, 0);
            gl.GetIntegerv(ffi::READ_FRAMEBUFFER_BINDING, &mut read);
            gl.GetIntegerv(ffi::DRAW_FRAMEBUFFER_BINDING, &mut draw);
            let scissor = gl.IsEnabled(ffi::SCISSOR_TEST);
            gl.GenFramebuffers(1, &mut scratch);
            if scratch == 0 {
                return false;
            }
            gl.BindFramebuffer(ffi::READ_FRAMEBUFFER, draw as u32);
            gl.BindFramebuffer(ffi::DRAW_FRAMEBUFFER, scratch);
            gl.FramebufferTexture2D(
                ffi::DRAW_FRAMEBUFFER,
                ffi::COLOR_ATTACHMENT0,
                ffi::TEXTURE_2D,
                self.texture.tex_id(),
                0,
            );
            let complete =
                gl.CheckFramebufferStatus(ffi::DRAW_FRAMEBUFFER) == ffi::FRAMEBUFFER_COMPLETE;
            if complete {
                gl.Disable(ffi::SCISSOR_TEST);
                gl.BlitFramebuffer(
                    0,
                    0,
                    viewport.w,
                    viewport.h,
                    0,
                    0,
                    size.w,
                    size.h,
                    ffi::COLOR_BUFFER_BIT,
                    ffi::LINEAR,
                );
                if scissor == ffi::TRUE {
                    gl.Enable(ffi::SCISSOR_TEST);
                }
            }
            gl.BindFramebuffer(ffi::READ_FRAMEBUFFER, read as u32);
            gl.BindFramebuffer(ffi::DRAW_FRAMEBUFFER, draw as u32);
            gl.DeleteFramebuffers(1, &scratch);
            complete && gl.GetError() == ffi::NO_ERROR
        })?;
        if !copied {
            return Ok(());
        }
        let origin = space.point(self.request.origin);
        let accent = self.request.accent.map_or((0.0, 0.0, 0.0, 0.0), |color| {
            let [_, r, g, b] = color.to_be_bytes();
            (r as f32 / 255., g as f32 / 255., b as f32 / 255., 0.42)
        });
        frame.render_texture_from_to(
            &self.texture,
            Rectangle::from_size(size.to_f64()),
            dst,
            damage,
            &[],
            Transform::Normal,
            1.0,
            Some(&self.program),
            &[
                Uniform::new("scene_size", (viewport.w as f32, viewport.h as f32)),
                Uniform::new("origin", (origin.x as f32, origin.y as f32)),
                Uniform::new("right_axis", space.direction((1., 0.))),
                Uniform::new("progress", self.request.progress),
                Uniform::new("accent", accent),
            ],
        )
    }
}

impl Element for DistortionWave {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        CommitCounter::default()
    }

    fn src(&self) -> Rectangle<f64, BufferCoords> {
        Rectangle::from_size(Size::from((
            f64::from(self.request.area.size.w),
            f64::from(self.request.area.size.h),
        )))
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.request.area
    }

    fn transform(&self) -> Transform {
        Transform::Normal
    }

    /// The wave refracts pixels across damage boundaries.
    fn damage_since(
        &self,
        _scale: Scale<f64>,
        _commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        DamageSet::from_slice(&[Rectangle::from_size(self.request.area.size)])
    }

    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::default()
    }

    fn alpha(&self) -> f32 {
        1.0
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl<R: GlesBacked> RenderElement<R> for DistortionWave {
    fn draw(
        &self,
        frame: &mut R::Frame<'_, '_>,
        _src: Rectangle<f64, BufferCoords>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), R::Error> {
        self.draw_gles(R::gles_frame(frame), dst, damage)
            .map_err(R::lift)
    }

    fn underlying_storage(&self, _renderer: &mut R) -> Option<UnderlyingStorage<'_>> {
        None
    }
}
