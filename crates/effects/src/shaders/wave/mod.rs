use smithay::backend::renderer::gles::{
    Capability, GlesError, GlesRenderer, GlesTexProgram, UniformName, UniformType,
};

pub struct WaveShader(pub GlesTexProgram);

impl WaveShader {
    pub fn init(renderer: &mut GlesRenderer) -> Result<(), GlesError> {
        if !renderer.capabilities().contains(&Capability::Blit) || Self::get(renderer).is_some() {
            return Ok(());
        }
        let program = renderer.compile_custom_texture_shader(
            include_str!("wave.frag"),
            &[
                UniformName::new("scene_size", UniformType::_2f),
                UniformName::new("origin", UniformType::_2f),
                UniformName::new("right_axis", UniformType::_2f),
                UniformName::new("progress", UniformType::_1f),
                UniformName::new("accent", UniformType::_4f),
            ],
        )?;
        renderer
            .egl_context()
            .user_data()
            .insert_if_missing(|| WaveShader(program));
        Ok(())
    }

    pub fn get(renderer: &GlesRenderer) -> Option<GlesTexProgram> {
        renderer
            .egl_context()
            .user_data()
            .get::<WaveShader>()
            .map(|shader| shader.0.clone())
    }
}
