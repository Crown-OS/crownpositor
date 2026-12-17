//! GLES effect programs and the elements which use them.
pub mod rendering;
pub mod shaders;
pub mod utils;
use crownpositor_color as color;
use shaders::{
    agent_glow::AgentGlowShader,
    blur::BlurShaders,
    border::BorderShader,
    color::ColorConvertShader,
    flood::FloodShader,
    glazed::{GlazedConvertShader, GlazedShader},
    lock_glyph::LockGlyphShader,
    rounded_corner::RoundedCornerShader,
    shadow::ShadowShader,
    sprite_blur::SpriteBlurShader,
    title_bar::TitleBarShader,
    warp::WarpShaders,
    wave::WaveShader,
};

use crownpositor_gpu::RenderInitError;
use smithay::backend::renderer::gles::GlesRenderer;

/// Each program has its own fallback. Never let one unsupported extension
/// prevent unrelated programs from being installed on this context.
pub fn compile_shaders(renderer: &mut GlesRenderer) -> Result<(), RenderInitError> {
    let mut failures = Vec::new();
    macro_rules! compile {
        ($($program:ident),+) => {$(
            if let Err(err) = $program::init(renderer) {
                failures.push(format!("{}: {err}", stringify!($program)));
            }
        )+};
    }
    compile!(
        RoundedCornerShader,
        ColorConvertShader,
        BlurShaders,
        BorderShader,
        AgentGlowShader,
        ShadowShader,
        WarpShaders,
        SpriteBlurShader,
        WaveShader,
        LockGlyphShader,
        FloodShader,
        TitleBarShader,
        GlazedShader,
        GlazedConvertShader
    );
    if failures.is_empty() {
        Ok(())
    } else {
        Err(RenderInitError::Shader(failures.join(", ")))
    }
}
