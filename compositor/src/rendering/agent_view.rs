//! What a monitor draws over an agent workspace the user watches: the
//! Takeover button, the edge glow and the dark backdrop, and the glow alone
//! while an agent acts on one of the user's own windows there.

use smithay::{
    backend::renderer::{
        ImportAll, ImportMem, Renderer,
        element::{
            Id, Kind, Wrap, memory::MemoryRenderBufferRenderElement, solid::SolidColorRenderElement,
        },
        utils::CommitCounter,
    },
    utils::{Physical, Point, Rectangle, Scale},
};

use crate::{
    rendering::{
        Elements, FrameStyle,
        decorate::TileDecorator,
        decoration::GlowRequest,
        element::CrownElement,
        takeover_button::{ButtonLook, button_pixels},
        unstretched::Unstretched,
    },
    shell::{
        agent_view::{AgentView, ControlGlow, ViewFrame},
        monitor::Monitor,
    },
};

const BACKDROP: [f32; 3] = [0.016, 0.016, 0.016];

/// The overlay of a watched or just taken over agent workspace, front to back.
pub(super) fn agent_view_elements<R, D>(
    elements: &mut Elements<R, D>,
    monitor: &Monitor,
    view: &AgentView,
    renderer: &mut R,
    decorator: &mut D,
    scale: Scale<f64>,
    style: &mut FrameStyle<'_>,
) where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + 'static,
    D: TileDecorator<R>,
{
    let frame = view.frame();
    let area = output_area(monitor, scale);
    let look = match (view.button_pressed, view.button_hovered) {
        (true, _) => ButtonLook::Pressed,
        (false, true) => ButtonLook::Hovered,
        (false, false) => ButtonLook::Rest,
    };
    button_elements::<R, D>(elements, renderer, area, scale, style, &frame, look);
    if let Some(progress) = view.wave_progress()
        && let Some(wave) = decorator.wave(
            renderer,
            crownpositor_effects::rendering::wave::WaveRequest {
                area,
                origin: (area.size.w / 2, area.size.h / 2).into(),
                progress,
                accent: Some(frame.color),
            },
        )
    {
        elements.push(CrownElement::Tile(Wrap::from(wave)));
    }
    glow_element(
        elements,
        renderer,
        decorator,
        GlowRequest {
            area,
            color: frame.color,
            alpha: frame.glow_alpha,
            turns: frame.glow_turns,
            density: scale.x,
            scale: frame.glow_scale,
        },
    );
    if frame.backdrop_alpha > 0.0 {
        let alpha = frame.backdrop_alpha;
        elements.push(CrownElement::Solid(SolidColorRenderElement::new(
            Id::new(),
            area,
            CommitCounter::default(),
            [
                BACKDROP[0] * alpha,
                BACKDROP[1] * alpha,
                BACKDROP[2] * alpha,
                alpha,
            ],
            Kind::Unspecified,
        )));
    }
}

/// The glow on one of the user's monitors while an agent acts there.
pub(super) fn control_glow_elements<R, D>(
    elements: &mut Elements<R, D>,
    monitor: &Monitor,
    glow: &ControlGlow,
    renderer: &mut R,
    decorator: &mut D,
    scale: Scale<f64>,
) where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + 'static,
    D: TileDecorator<R>,
{
    if let Some((id, [x, y, width, height])) = monitor.control_mark()
        && let Some(tile) = monitor.active().tile(id).filter(|t| !t.is_minimized())
    {
        let clip = super::Placed::new(tile, Point::default(), scale).clip;
        let mark = Rectangle::new(
            clip.loc
                + Point::from((
                    (x as f64 * scale.x).round() as i32,
                    (y as f64 * scale.y).round() as i32,
                )),
            (
                (width as f64 * scale.x).round() as i32,
                (height as f64 * scale.y).round() as i32,
            )
                .into(),
        );
        if let Some(area) = clip.intersection(mark) {
            let alpha = glow.alpha();
            let color = [0.14 * alpha, 0.73 * alpha, alpha, alpha];
            let (x, y, w, h) = (area.loc.x, area.loc.y, area.size.w, area.size.h);
            let t = ((3.0 * scale.x).round() as i32).max(1).min(w).min(h);
            for (left, top, width, height) in [
                (x, y, w, t),
                (x, y + h - t, w, t),
                (x, y, t, h),
                (x + w - t, y, t, h),
            ] {
                elements.push(CrownElement::Solid(SolidColorRenderElement::new(
                    Id::new(),
                    Rectangle::new((left, top).into(), (width, height).into()),
                    CommitCounter::default(),
                    color,
                    Kind::Unspecified,
                )));
            }
        }
    }
    glow_element(
        elements,
        renderer,
        decorator,
        GlowRequest {
            area: output_area(monitor, scale),
            color: glow.color,
            alpha: glow.alpha(),
            turns: glow.turns(),
            density: scale.x,
            scale: 1.0,
        },
    );
}

pub(super) fn output_area(monitor: &Monitor, scale: Scale<f64>) -> Rectangle<i32, Physical> {
    Rectangle::from_size(
        monitor
            .geometry()
            .size
            .to_f64()
            .to_physical(scale)
            .to_i32_round(),
    )
}

fn glow_element<R, D>(
    elements: &mut Elements<R, D>,
    renderer: &mut R,
    decorator: &mut D,
    request: GlowRequest,
) where
    R: Renderer + ImportAll + ImportMem,
    D: TileDecorator<R>,
{
    if let Some(glow) = decorator.agent_glow(renderer, request) {
        elements.push(CrownElement::Tile(Wrap::from(glow)));
    }
}

fn button_elements<R, D>(
    elements: &mut Elements<R, D>,
    renderer: &mut R,
    area: Rectangle<i32, Physical>,
    scale: Scale<f64>,
    style: &mut FrameStyle<'_>,
    frame: &ViewFrame,
    look: ButtonLook,
) where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + 'static,
    D: TileDecorator<R>,
{
    if frame.button_alpha <= 0.0 {
        return;
    }
    let Some(pixels) = button_pixels(style.text, scale.x, look) else {
        return;
    };
    let grow = frame.button_scale / crate::shell::agent_view::BUTTON_SCALE;
    let centre = area.size.to_f64().downscale(2.0).to_point();
    let size = pixels.body_size.to_f64().upscale(grow);
    let origin = centre - size.downscale(2.0).to_point();
    let label_height = f64::from(pixels.label_size.h) * grow;
    let label_origin = origin
        + Point::<f64, Physical>::from((
            f64::from(pixels.label_left) * grow,
            (size.h - label_height) / 2.0,
        ));
    let alpha = frame.button_alpha;
    push_sprite::<R, D>(
        elements,
        renderer,
        label_origin,
        &pixels.label,
        scale,
        grow,
        alpha,
    );
    push_sprite::<R, D>(elements, renderer, origin, &pixels.body, scale, grow, alpha);
}

fn push_sprite<R, D>(
    elements: &mut Elements<R, D>,
    renderer: &mut R,
    origin: Point<f64, Physical>,
    buffer: &smithay::backend::renderer::element::memory::MemoryRenderBuffer,
    scale: Scale<f64>,
    grow: f64,
    alpha: f32,
) where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + 'static,
    D: TileDecorator<R>,
{
    let Ok(element) = MemoryRenderBufferRenderElement::from_buffer(
        renderer,
        origin,
        buffer,
        Some(alpha),
        None,
        None,
        Kind::Unspecified,
    ) else {
        return;
    };
    let sprite = Unstretched::at_own_size(element, scale);
    if (grow - 1.0).abs() < f64::EPSILON {
        elements.push(sprite.into());
    } else {
        elements.push(CrownElement::Zoomed(
            smithay::backend::renderer::element::utils::RescaleRenderElement::from_element(
                sprite,
                origin.to_i32_round(),
                grow,
            ),
        ));
    }
}
