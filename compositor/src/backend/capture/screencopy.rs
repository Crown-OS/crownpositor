//! The render side of `wlr-screencopy`: whole outputs or regions of them,
//! one frame per request.

use std::time::Duration;

use smithay::{
    output::Output,
    utils::{Buffer as BufferCoords, Logical, Rectangle, Size},
};

use protocols::{
    crownos_screencast::CursorMode,
    wlr_screencopy::{ScreencopyConstraints, ScreencopyFrame},
};

use crate::backend::capture::{
    copy::{Copier, image_size},
    render::{CaptureError, CaptureRenderer, Scene},
    source::Placement,
};

/// How long an output's copier is kept after its last use.
const COPIER_LIFETIME: Duration = Duration::from_secs(5);

pub struct PendingScreencopy {
    pub frame: ScreencopyFrame,
    pub output: Output,
    /// Whether the output changed since the request, or the request did not
    /// ask to wait for that.
    pub due: bool,
}

struct OutputCopier {
    output: Output,
    copier: Copier,
    last_used: Duration,
}

impl OutputCopier {
    fn expiry(&self) -> Duration {
        self.last_used + COPIER_LIFETIME
    }
}

/// One copier per captured output, so repeated copies keep their effect
/// caches and redraw only what went stale in each buffer. It holds textures
/// as large as the output, so an idle one is dropped.
#[derive(Default)]
pub struct Screencopies {
    pub pending: Vec<PendingScreencopy>,
    copiers: Vec<OutputCopier>,
    /// When the loop wakes up to drop the idle copiers.
    pub wakes_at: Option<Duration>,
}

impl Screencopies {
    pub fn push(&mut self, frame: ScreencopyFrame, output: Output) {
        let due = !frame.with_damage;
        self.pending.push(PendingScreencopy { frame, output, due });
    }

    pub fn mark_output_damaged(&mut self, output: &Output) {
        for pending in self
            .pending
            .iter_mut()
            .filter(|pending| pending.output == *output)
        {
            pending.due = true;
        }
    }

    pub fn output_removed(&mut self, output: &Output) {
        self.pending.retain(|pending| pending.output != *output);
        self.copiers.retain(|kept| kept.output != *output);
    }

    pub fn copier(&mut self, output: &Output, now: Duration) -> &mut Copier {
        let index = match self.copiers.iter().position(|kept| kept.output == *output) {
            Some(index) => index,
            None => {
                self.copiers.push(OutputCopier {
                    output: output.clone(),
                    copier: Copier::default(),
                    last_used: now,
                });
                self.copiers.len() - 1
            }
        };
        let used = &mut self.copiers[index];
        used.last_used = now;
        &mut used.copier
    }

    /// When the next copier that no frame waits for is due to be dropped.
    pub fn next_expiry(&self) -> Option<Duration> {
        self.copiers
            .iter()
            .filter(|kept| !is_awaited(&self.pending, &kept.output))
            .map(OutputCopier::expiry)
            .min()
    }

    pub fn drop_idle_copiers(&mut self, now: Duration) {
        drop_idle(&mut self.copiers, now, |output| {
            is_awaited(&self.pending, output)
        });
    }
}

fn is_awaited(pending: &[PendingScreencopy], output: &Output) -> bool {
    pending.iter().any(|pending| pending.output == *output)
}

fn drop_idle(copiers: &mut Vec<OutputCopier>, now: Duration, is_awaited: impl Fn(&Output) -> bool) {
    copiers.retain(|kept| now < kept.expiry() || is_awaited(&kept.output));
}

/// The buffer a capture of `placement`'s output needs, whole or `region`.
/// Unlike the other capture protocols, screencopy hands out the output's own
/// buffer orientation, and clients turn it upright by the output transform.
pub fn constraints(
    placement: &Placement<'_>,
    region: Option<Rectangle<i32, Logical>>,
    dmabuf: Option<smithay::backend::allocator::Fourcc>,
) -> Option<ScreencopyConstraints> {
    let size = match region {
        None => buffer_size(placement),
        Some(region) => crop(placement, region)?.size,
    };
    Some(ScreencopyConstraints {
        size,
        dmabuf: dmabuf.filter(|_| region.is_none()),
    })
}

fn buffer_size(placement: &Placement<'_>) -> Size<i32, BufferCoords> {
    let size = placement
        .output()
        .current_transform()
        .invert()
        .transform_size(image_size(placement));
    Size::from((size.w, size.h))
}

/// `region`, output-local logical, as a rect of the output's buffer.
pub fn crop(
    placement: &Placement<'_>,
    region: Rectangle<i32, Logical>,
) -> Option<Rectangle<i32, BufferCoords>> {
    let image = image_size(placement);
    let upright = region
        .to_physical_precise_round(placement.scale())
        .intersection(Rectangle::from_size(image))?;
    let turned = placement
        .output()
        .current_transform()
        .invert()
        .transform_rect_in(upright, &image);
    Some(Rectangle::new(
        (turned.loc.x, turned.loc.y).into(),
        (turned.size.w, turned.size.h).into(),
    ))
}

/// Fills the frame's buffer and returns its damage, or `None` when nothing
/// changed and the frame keeps waiting.
pub fn copy<R>(
    renderer: &mut R,
    copier: &mut Copier,
    frame: &ScreencopyFrame,
    scene: Scene<'_>,
) -> Result<Option<Vec<Rectangle<i32, BufferCoords>>>, CaptureError>
where
    R: CaptureRenderer,
    R::TextureId: Send + Clone + 'static,
{
    let image = buffer_size(&scene.placement);
    let transform = scene.placement.output().current_transform();
    let region = match frame.region {
        Some(region) => Some(
            crop(&scene.placement, region)
                .ok_or_else(|| CaptureError::Render("the region left the output".into()))?,
        ),
        None => None,
    };
    let cursor_mode = if frame.overlay_cursor {
        CursorMode::Embedded
    } else {
        CursorMode::Hidden
    };
    let drawn = copier.draw(
        renderer,
        scene,
        &frame.buffer,
        cursor_mode,
        transform,
        region,
        !frame.with_damage,
    )?;
    // The whole buffer: damage is tracked per buffer and several clients may
    // share one output's copier, so a precise region would be right for at
    // most one of them.
    let size = region.map_or(image, |region| region.size);
    Ok(drawn.map(|_| vec![Rectangle::from_size(size)]))
}

#[cfg(test)]
mod tests {
    use smithay::output::{PhysicalProperties, Subpixel};

    use super::*;

    const MOMENT: Duration = Duration::from_millis(1);

    fn output(name: &str) -> Output {
        Output::new(
            name.into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: String::new(),
                model: String::new(),
                serial_number: String::new(),
            },
        )
    }

    fn kept(screencopies: &Screencopies) -> Vec<String> {
        let copiers = screencopies.copiers.iter();
        copiers.map(|kept| kept.output.name()).collect()
    }

    #[test]
    fn a_copier_goes_when_it_was_idle_for_its_lifetime() {
        let mut screencopies = Screencopies::default();
        let started = Duration::from_secs(100);
        screencopies.copier(&output("early"), started);
        screencopies.copier(&output("late"), started + MOMENT);
        assert_eq!(screencopies.next_expiry(), Some(started + COPIER_LIFETIME));

        screencopies.drop_idle_copiers(started + COPIER_LIFETIME - MOMENT);
        assert_eq!(kept(&screencopies), ["early", "late"]);

        screencopies.drop_idle_copiers(started + COPIER_LIFETIME);
        assert_eq!(kept(&screencopies), ["late"]);

        screencopies.drop_idle_copiers(started + COPIER_LIFETIME + MOMENT);
        assert!(kept(&screencopies).is_empty());
        assert_eq!(screencopies.next_expiry(), None);
    }

    #[test]
    fn a_client_that_captures_repeatedly_keeps_its_copier() {
        let mut screencopies = Screencopies::default();
        let output = output("captured");
        let pause = COPIER_LIFETIME - MOMENT;
        for copy in 0..10 {
            let now = pause * copy;
            screencopies.copier(&output, now);
            screencopies.drop_idle_copiers(now + pause);
            assert_eq!(kept(&screencopies), ["captured"]);
        }
    }

    #[test]
    fn a_copier_with_a_waiting_frame_stays() {
        let mut screencopies = Screencopies::default();
        screencopies.copier(&output("idle"), Duration::ZERO);
        screencopies.copier(&output("awaited"), Duration::ZERO);

        let long_after = COPIER_LIFETIME * 100;
        drop_idle(&mut screencopies.copiers, long_after, |output| {
            output.name() == "awaited"
        });
        assert_eq!(kept(&screencopies), ["awaited"]);
    }
}
