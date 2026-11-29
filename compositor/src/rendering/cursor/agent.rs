//! An agent's cursor: a black arrow outlined in white with a label in the
//! agent's colour carrying its name, the way collaborative editors show who
//! else is in the document. The look is the one of the CrownOS UI kit.

use std::collections::HashMap;

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            ImportAll, ImportMem, Renderer,
            element::{
                Kind,
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
            },
        },
    },
    utils::{Logical, Physical, Point, Scale, Transform},
};
use tiny_skia::{
    Color, FillRule, GradientStop, LineJoin, LinearGradient, Paint, PathBuilder, Pixmap, Rect,
    SpreadMode, Stroke,
};

use crate::{
    rendering::{cursor::builtin::ARROW, decoration::label::Label, unstretched::Unstretched},
    utils::id::OutputId,
};

/// The arrow's logical size, the same as a themed cursor.
const ARROW_SIZE: f64 = 24.0;
/// Where the flag hangs off the arrow, as a fraction of its size.
const FLAG_OFFSET: (f64, f64) = (0.6, 0.9);
const FLAG_PADDING: f64 = 5.0;
/// The corner by the arrow is nearly square; the others are round.
const FLAG_ARROW_RADIUS: f64 = 2.0;
const FLAG_RING: f64 = 1.0;
const LIGHTEN_TOP: f32 = 0.12;
const DARKEN_RING: f32 = 0.18;
const SHADOW_ALPHA: u8 = 115;
const SCALE_QUANTUM: f64 = 1000.0;

pub struct AgentOverlay {
    pub position: Point<f64, Logical>,
    /// The agent output the cursor works on; `None` for the shared `HEADLESS-1`.
    pub output: Option<OutputId>,
    color: [u8; 3],
    /// The name, rasterised once per output scale by the compositor's text
    /// renderer, keyed by scale in thousandths.
    labels: HashMap<u32, Label>,
    arrows: HashMap<u32, MemoryRenderBuffer>,
    flags: HashMap<(u32, i32, i32), MemoryRenderBuffer>,
}

impl AgentOverlay {
    pub fn new(
        position: Point<f64, Logical>,
        output: Option<OutputId>,
        color: u32,
        labels: Vec<(f64, Label)>,
    ) -> Self {
        Self {
            position,
            output,
            color: [(color >> 16) as u8, (color >> 8) as u8, color as u8],
            labels: labels
                .into_iter()
                .map(|(scale, label)| (scale_key(scale), label))
                .collect(),
            arrows: HashMap::new(),
            flags: HashMap::new(),
        }
    }

    pub fn render<R, E>(
        &mut self,
        elements: &mut Vec<E>,
        renderer: &mut R,
        local: Point<f64, Logical>,
        scale: Scale<f64>,
        alpha: f32,
    ) where
        R: Renderer + ImportAll + ImportMem,
        R::TextureId: Send + Clone + 'static,
        E: From<Unstretched<MemoryRenderBufferRenderElement<R>>>,
    {
        let pixels = (ARROW_SIZE * scale.x).round().max(1.0) as u32;
        let color = self.color;
        let arrow = self
            .arrows
            .entry(pixels)
            .or_insert_with(|| raster_arrow(pixels));
        let tip = local.to_physical(scale).to_i32_round::<i32>().to_f64();

        let Some(label) = self.labels.get(&scale_key(scale.x)) else {
            push(elements, renderer, tip, arrow, scale, alpha);
            return;
        };
        let vertical = (FLAG_PADDING * scale.x).round() as i32;
        let height = label.size.h + 2 * vertical;
        let horizontal = height / 2;
        let width = label.size.w + 2 * horizontal;
        let flag = self
            .flags
            .entry((pixels, width, height))
            .or_insert_with(|| {
                raster_flag(
                    width,
                    height,
                    FLAG_ARROW_RADIUS * scale.x,
                    FLAG_RING * scale.x,
                    color,
                )
            });
        let origin = tip
            + Point::<f64, Physical>::from((
                (ARROW_SIZE * FLAG_OFFSET.0 * scale.x).round(),
                (ARROW_SIZE * FLAG_OFFSET.1 * scale.x).round(),
            ));
        push(elements, renderer, tip, arrow, scale, alpha);
        push(
            elements,
            renderer,
            origin + Point::from((f64::from(horizontal), f64::from(vertical))),
            &label.buffer,
            scale,
            alpha,
        );
        push(elements, renderer, origin, flag, scale, alpha);
    }
}

fn push<R, E>(
    elements: &mut Vec<E>,
    renderer: &mut R,
    location: Point<f64, Physical>,
    buffer: &MemoryRenderBuffer,
    scale: Scale<f64>,
    alpha: f32,
) where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + 'static,
    E: From<Unstretched<MemoryRenderBufferRenderElement<R>>>,
{
    match MemoryRenderBufferRenderElement::from_buffer(
        renderer,
        location,
        buffer,
        Some(alpha),
        None,
        None,
        Kind::Cursor,
    ) {
        Ok(element) => elements.push(E::from(Unstretched::at_own_size(element, scale))),
        Err(_) => tracing::warn!("failed to import an agent cursor"),
    }
}

fn scale_key(scale: f64) -> u32 {
    (scale * SCALE_QUANTUM).round() as u32
}

fn buffer_from(pixmap: Pixmap) -> MemoryRenderBuffer {
    let (width, height) = (pixmap.width() as i32, pixmap.height() as i32);
    MemoryRenderBuffer::from_slice(
        pixmap.data(),
        Fourcc::Abgr8888,
        (width, height),
        1,
        Transform::Normal,
        None,
    )
}

/// The built-in arrow in black, outlined in white over a soft shadow, so it reads against any
/// desktop and never passes for the user's own.
fn raster_arrow(size: u32) -> MemoryRenderBuffer {
    let Some(mut pixmap) = Pixmap::new(size, size) else {
        return empty_buffer();
    };
    let width = (size as f32 / 14.0).max(1.0);
    let span = size as f32 - 3.0 * width;
    let mut builder = PathBuilder::new();
    for (index, (x, y)) in ARROW.iter().enumerate() {
        let (x, y) = (width + x * span, width + y * span);
        if index == 0 {
            builder.move_to(x, y);
        } else {
            builder.line_to(x, y);
        }
    }
    builder.close();
    if let Some(path) = builder.finish() {
        let outline = Stroke {
            width,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        let shadow_offset = tiny_skia::Transform::from_translate(0.0, width * 0.7);
        pixmap.stroke_path(
            &path,
            &solid(0, 0, 0, SHADOW_ALPHA),
            &outline,
            shadow_offset,
            None,
        );
        let identity = tiny_skia::Transform::identity();
        pixmap.fill_path(
            &path,
            &solid(0, 0, 0, 255),
            FillRule::Winding,
            identity,
            None,
        );
        pixmap.stroke_path(&path, &solid(255, 255, 255, 255), &outline, identity, None);
    }
    buffer_from(pixmap)
}

fn solid(red: u8, green: u8, blue: u8, alpha: u8) -> Paint<'static> {
    let mut paint = smooth_paint();
    paint.set_color_rgba8(red, green, blue, alpha);
    paint
}

fn empty_buffer() -> MemoryRenderBuffer {
    MemoryRenderBuffer::from_slice(
        &[0; 4],
        Fourcc::Abgr8888,
        (1, 1),
        1,
        Transform::Normal,
        None,
    )
}

fn mix(color: [u8; 3], toward: f32, amount: f32) -> Color {
    let channel = |value: u8| {
        let value = f32::from(value) / 255.0;
        value + (toward - value) * amount
    };
    Color::from_rgba(channel(color[0]), channel(color[1]), channel(color[2]), 1.0)
        .unwrap_or(Color::BLACK)
}

/// A pill in a gradient of the agent's colour with a thin darker ring. The corner nearest the
/// arrow is nearly square, so the label reads as hanging off it.
fn raster_flag(
    width: i32,
    height: i32,
    arrow_radius: f64,
    ring: f64,
    color: [u8; 3],
) -> MemoryRenderBuffer {
    let Some(mut pixmap) = Pixmap::new(width.max(1) as u32, height.max(1) as u32) else {
        return empty_buffer();
    };
    let inset = ring as f32 / 2.0;
    let Some(rect) = Rect::from_ltrb(inset, inset, width as f32 - inset, height as f32 - inset)
    else {
        return buffer_from(pixmap);
    };
    let Some(path) = rounded(rect, arrow_radius as f32, rect.height() / 2.0) else {
        return buffer_from(pixmap);
    };
    let mut fill = smooth_paint();
    if let Some(shader) = LinearGradient::new(
        tiny_skia::Point::from_xy(0.0, 0.0),
        tiny_skia::Point::from_xy(0.0, height as f32),
        vec![
            GradientStop::new(0.0, mix(color, 1.0, LIGHTEN_TOP)),
            GradientStop::new(1.0, mix(color, 1.0, 0.0)),
        ],
        SpreadMode::Pad,
        tiny_skia::Transform::identity(),
    ) {
        fill.shader = shader;
    }
    let identity = tiny_skia::Transform::identity();
    pixmap.fill_path(&path, &fill, FillRule::Winding, identity, None);
    let mut edge = smooth_paint();
    edge.set_color(mix(color, 0.0, DARKEN_RING));
    let stroke = Stroke {
        width: ring as f32,
        ..Stroke::default()
    };
    pixmap.stroke_path(&path, &edge, &stroke, identity, None);
    buffer_from(pixmap)
}

/// A rectangle with a `first` radius at the top-left corner and `rest` at the others.
fn rounded(rect: Rect, first: f32, rest: f32) -> Option<tiny_skia::Path> {
    let limit = (rect.width() / 2.0).min(rect.height() / 2.0);
    let (first, rest) = (first.min(limit), rest.min(limit));
    let (left, top, right, bottom) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    let mut builder = PathBuilder::new();
    builder.move_to(left + first, top);
    builder.line_to(right - rest, top);
    builder.quad_to(right, top, right, top + rest);
    builder.line_to(right, bottom - rest);
    builder.quad_to(right, bottom, right - rest, bottom);
    builder.line_to(left + rest, bottom);
    builder.quad_to(left, bottom, left, bottom - rest);
    builder.line_to(left, top + first);
    builder.quad_to(left, top, left + first, top);
    builder.close();
    builder.finish()
}

/// A paint with antialiasing on, which every shape here wants.
fn smooth_paint() -> Paint<'static> {
    Paint {
        anti_alias: true,
        ..Paint::default()
    }
}
