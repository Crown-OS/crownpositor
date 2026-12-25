use smithay::backend::{
    egl::{EGLContext, EGLDisplay, context::ContextPriority},
    renderer::{
        gles::{Capability, GlesRenderer},
        multigpu::gbm::Error,
    },
};

/// Makes the renderer of one GPU, in a high-priority context so that a heavyweight client
/// cannot starve the compositor.
///
/// Texture fences are off. Smithay makes one for each texture it draws, to order contexts that
/// share textures, and this context shares none. The NVIDIA driver keeps a small record of each
/// fence until the process ends, which adds up to hundreds of megabytes in a long session.
pub fn unshared_renderer(display: &EGLDisplay) -> Result<GlesRenderer, Error> {
    let context = EGLContext::new_with_priority(display, ContextPriority::High)?;
    // SAFETY: the context is new, so no other thread uses it and no other context shares it.
    let renderer = unsafe {
        let supported = GlesRenderer::supported_capabilities(&context)?;
        GlesRenderer::with_capabilities(context, without_texture_fences(supported))?
    };
    Ok(renderer)
}

fn without_texture_fences(supported: Vec<Capability>) -> impl Iterator<Item = Capability> {
    supported
        .into_iter()
        .filter(|capability| *capability != Capability::Fencing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_texture_fences_are_dropped() {
        let supported = vec![
            Capability::Instancing,
            Capability::Blit,
            Capability::Fencing,
            Capability::ExportFence,
        ];
        assert_eq!(
            without_texture_fences(supported).collect::<Vec<_>>(),
            [
                Capability::Instancing,
                Capability::Blit,
                Capability::ExportFence
            ]
        );
    }
}
