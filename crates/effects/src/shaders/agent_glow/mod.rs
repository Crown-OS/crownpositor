//! The agent glow shader program: the edge glow of a screen that an agent
//! controls. A pixel program like the border one, compiled once per GL context
//! and fetched through a fallible [`AgentGlowShader::get`], so a compile
//! failure costs the glow and nothing else.

use smithay::backend::renderer::gles::{
    GlesError, GlesPixelProgram, GlesRenderer, Uniform, UniformName, UniformType,
};

static AGENT_GLOW_SHADER: &str = include_str!("./agent_glow.frag");

#[derive(Debug, Clone)]
pub struct AgentGlowShader(pub GlesPixelProgram);

/// The values of one glow.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlowUniforms {
    pub main: [f32; 3],
    pub light: [f32; 3],
    pub deep: [f32; 3],
    pub turns: f32,
    pub density: f32,
    pub spread: f32,
}

impl AgentGlowShader {
    fn uniforms() -> [UniformName<'static>; 6] {
        [
            UniformName::new("color_main", UniformType::_3f),
            UniformName::new("color_light", UniformType::_3f),
            UniformName::new("color_deep", UniformType::_3f),
            UniformName::new("turns", UniformType::_1f),
            UniformName::new("density", UniformType::_1f),
            UniformName::new("spread", UniformType::_1f),
        ]
    }

    pub fn init(renderer: &mut GlesRenderer) -> Result<(), GlesError> {
        let program = renderer.compile_custom_pixel_shader(AGENT_GLOW_SHADER, &Self::uniforms())?;
        renderer
            .egl_context()
            .user_data()
            .insert_if_missing(|| AgentGlowShader(program));
        Ok(())
    }

    pub fn get(renderer: &GlesRenderer) -> Option<GlesPixelProgram> {
        renderer
            .egl_context()
            .user_data()
            .get::<AgentGlowShader>()
            .map(|shader| shader.0.clone())
    }

    pub fn values(glow: GlowUniforms) -> [Uniform<'static>; 6] {
        [
            Uniform::new("color_main", glow.main),
            Uniform::new("color_light", glow.light),
            Uniform::new("color_deep", glow.deep),
            Uniform::new("turns", glow.turns),
            Uniform::new("density", glow.density),
            Uniform::new("spread", glow.spread),
        ]
    }
}
