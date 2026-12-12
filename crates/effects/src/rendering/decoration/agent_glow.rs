//! The edge glow of a screen an agent controls, as a render element: one
//! full-output pass of [`AgentGlowShader`].

use smithay::{
    backend::renderer::{
        element::{Element, Id, Kind, RenderElement, UnderlyingStorage},
        gles::{GlesError, GlesFrame, GlesPixelProgram, GlesRenderer},
        utils::{CommitCounter, DamageSet, OpaqueRegions},
    },
    utils::{
        Buffer as BufferCoords, Physical, Rectangle, Scale, Size, Transform, user_data::UserDataMap,
    },
};

use crate::{
    rendering::gles::GlesBacked,
    shaders::agent_glow::{AgentGlowShader, GlowUniforms},
};

const LIGHTEN: f32 = 0.45;
const DEEPEN: f32 = 0.35;
const DEEP: [f32; 3] = [0.059, 0.024, 0.235];

/// What the caller asks for: the agent's colour over `area`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlowRequest {
    pub area: Rectangle<i32, Physical>,
    pub color: u32,
    pub alpha: f32,
    pub turns: f32,
    pub density: f64,
    /// How much the glow has grown past the screen edge, as a fraction (the Takeover's 1.04).
    pub scale: f64,
}

#[derive(Debug)]
pub struct AgentGlow {
    id: Id,
    commit: CommitCounter,
    program: Option<GlesPixelProgram>,
    area: Rectangle<i32, Physical>,
    uniforms: GlowUniforms,
    alpha: f32,
}

impl AgentGlow {
    pub fn new(renderer: &GlesRenderer, request: GlowRequest) -> Option<Self> {
        if request.alpha <= 0.0 || request.area.is_empty() {
            return None;
        }
        let main = rgb(request.color);
        let growth = (request.scale - 1.0) * f64::from(request.area.size.w) / 2.0;
        let mut commit = CommitCounter::default();
        commit.increment();
        Some(Self {
            id: Id::new(),
            commit,
            program: AgentGlowShader::get(renderer),
            area: request.area,
            uniforms: GlowUniforms {
                main,
                light: mix(main, [1.0; 3], LIGHTEN),
                deep: mix(main, DEEP, DEEPEN),
                turns: request.turns,
                density: request.density as f32,
                spread: (growth / request.density) as f32,
            },
            alpha: request.alpha,
        })
    }

    fn draw_gles(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, BufferCoords>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        let Some(program) = self.program.as_ref() else {
            return Ok(());
        };
        let size: Size<i32, BufferCoords> = Size::from((self.area.size.w, self.area.size.h));
        frame.render_pixel_shader_to(
            program,
            src,
            dst,
            size,
            Some(damage),
            self.alpha,
            &AgentGlowShader::values(self.uniforms),
        )
    }
}

fn rgb(color: u32) -> [f32; 3] {
    let [_, red, green, blue] = color.to_be_bytes();
    [
        f32::from(red) / 255.0,
        f32::from(green) / 255.0,
        f32::from(blue) / 255.0,
    ]
}

fn mix(from: [f32; 3], to: [f32; 3], amount: f32) -> [f32; 3] {
    [
        from[0] + (to[0] - from[0]) * amount,
        from[1] + (to[1] - from[1]) * amount,
        from[2] + (to[2] - from[2]) * amount,
    ]
}

impl Element for AgentGlow {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn src(&self) -> Rectangle<f64, BufferCoords> {
        Rectangle::from_size(Size::from((
            f64::from(self.area.size.w),
            f64::from(self.area.size.h),
        )))
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.area
    }

    fn transform(&self) -> Transform {
        Transform::Normal
    }

    /// The glow turns every frame, so all of it is new each time.
    fn damage_since(
        &self,
        _scale: Scale<f64>,
        _commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        DamageSet::from_slice(&[Rectangle::from_size(self.area.size)])
    }

    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::default()
    }

    fn alpha(&self) -> f32 {
        self.alpha
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl<R: GlesBacked> RenderElement<R> for AgentGlow {
    fn draw(
        &self,
        frame: &mut R::Frame<'_, '_>,
        src: Rectangle<f64, BufferCoords>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), R::Error> {
        self.draw_gles(R::gles_frame(frame), src, dst, damage)
            .map_err(R::lift)
    }

    fn underlying_storage(&self, _renderer: &mut R) -> Option<UnderlyingStorage<'_>> {
        None
    }
}
