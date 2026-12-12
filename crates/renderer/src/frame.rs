//! One set of physical bounds and effect decisions for display and capture.
use crate::corners::CornerMemory;
use crownpositor_effects::rendering::blur::{BlurCache, BlurConfig, BlurSession, ContentDamage};
use smithay::utils::{Physical, Rectangle, Transform};

pub struct FrameRequest {
    pub bounds: Rectangle<i32, Physical>,
    pub transform: Transform,
}

/// Immutable scene properties affecting the whole output.
pub struct SceneSnapshot {
    pub locked: bool,
    pub fullscreen: bool,
    pub blur: BlurConfig,
}

pub struct RenderPlan<'a> {
    pub content: ContentDamage,
    pub blur: Option<BlurSession<'a>>,
}

impl FrameRequest {
    pub fn prepare<'a>(
        self,
        scene: SceneSnapshot,
        cache: &'a mut BlurCache,
        corners: &mut CornerMemory,
        begin_canvases: impl FnOnce(),
    ) -> RenderPlan<'a> {
        cache.begin_frame();
        corners.begin_frame();
        begin_canvases();
        let content = cache.content();
        let config = if scene.locked {
            scene.blur.for_lock()
        } else {
            scene.blur
        };
        let blur = (config.enabled && (scene.locked || !scene.fullscreen)).then_some(BlurSession {
            cache,
            config,
            transform: self.transform,
            output: self.bounds,
        });
        RenderPlan { content, blur }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_effects_override_fullscreen_and_disabled_desktop_blur() {
        let mut cache = BlurCache::default();
        let mut corners = CornerMemory::default();
        for (locked, fullscreen, enabled, expected) in [
            (false, false, false, false),
            (false, false, true, true),
            (false, true, true, false),
            (true, true, false, true),
        ] {
            let request = FrameRequest {
                bounds: Rectangle::from_size((640, 480).into()),
                transform: Transform::_90,
            };
            let scene = SceneSnapshot {
                locked,
                fullscreen,
                blur: BlurConfig {
                    enabled,
                    ..Default::default()
                },
            };
            let plan = request.prepare(scene, &mut cache, &mut corners, || {});
            assert_eq!(plan.blur.is_some(), expected);
            if let Some(session) = plan.blur {
                assert_eq!(session.transform, Transform::_90);
            }
        }
    }
}
