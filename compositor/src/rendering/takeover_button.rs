//! The Takeover button: the crownos.org primary arrow button, rasterised on the
//! CPU once per scale and look. Silver pill, thin ring, a white highlight along
//! the top, the label in Inter and a black badge with a white arrow.

use std::{cell::RefCell, collections::HashMap};

use smithay::{
    backend::{allocator::Fourcc, renderer::element::memory::MemoryRenderBuffer},
    utils::{Logical, Size, Transform},
};
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, PathBuilder, Pixmap,
    Rect, SpreadMode, Stroke,
};

use crate::{rendering::decoration::TextRenderer, shell::agent_view::BUTTON_SCALE};

pub const LABEL: &str = "Takeover";
const HEIGHT: f64 = 48.0;
const PADDING_LEFT: f64 = 20.0;
const GAP: f64 = 20.0;
const BADGE: f64 = 36.0;
const PADDING_RIGHT: f64 = 6.0;
const FONT_SIZE: f64 = 17.0;
const LABEL_FONT_SIZE: f64 = 13.0;
const ARROW: f64 = 18.0;
const ARROW_STROKE: f64 = 1.75;
const INK: [f32; 4] = [0.016, 0.016, 0.016, 1.0];
const SCALE_QUANTUM: f64 = 1000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ButtonLook {
    Rest,
    Hovered,
    Pressed,
}

impl ButtonLook {
    fn fill(self) -> ([u8; 3], [u8; 3]) {
        match self {
            Self::Rest => ([0xf5, 0xf5, 0xf7], [0xd2, 0xd2, 0xd8]),
            Self::Hovered => ([0xff, 0xff, 0xff], [0xf2, 0xf2, 0xf5]),
            Self::Pressed => ([0xc8, 0xc8, 0xcf], [0xad, 0xad, 0xb6]),
        }
    }

    fn ring(self) -> [u8; 3] {
        match self {
            Self::Hovered => [0xff, 0xff, 0xff],
            Self::Rest | Self::Pressed => [0xc2, 0xc2, 0xc9],
        }
    }
}

/// The button's pixels at one scale: the body and the label to lay over it.
pub struct ButtonPixels {
    pub body: MemoryRenderBuffer,
    pub body_size: Size<i32, smithay::utils::Physical>,
    pub label: MemoryRenderBuffer,
    pub label_size: Size<i32, smithay::utils::Buffer>,
    /// Where the label's left edge sits in the body, in physical pixels.
    pub label_left: i32,
}

thread_local! {
    static BODIES: RefCell<HashMap<(u32, ButtonLook, i32), MemoryRenderBuffer>> =
        RefCell::new(HashMap::new());
}

/// The text's own scale factor that sets Inter at the button's font size.
fn label_scale(scale: f64) -> f64 {
    scale * BUTTON_SCALE * FONT_SIZE / LABEL_FONT_SIZE
}

/// The button's logical size on screen, for hit-testing.
pub fn button_size(text: &mut TextRenderer) -> Size<f64, Logical> {
    let label = f64::from(text.measure(LABEL, label_scale(1.0), INK, false));
    Size::from((
        PADDING_LEFT * BUTTON_SCALE + label + (GAP + BADGE + PADDING_RIGHT) * BUTTON_SCALE,
        HEIGHT * BUTTON_SCALE,
    ))
}

pub fn button_pixels(
    text: &mut TextRenderer,
    scale: f64,
    look: ButtonLook,
) -> Option<ButtonPixels> {
    let label = text.label(LABEL, label_scale(scale), INK, false)?.clone();
    let unit = scale * BUTTON_SCALE;
    let label_left = (PADDING_LEFT * unit).round() as i32;
    let width = label_left + label.size.w + ((GAP + BADGE + PADDING_RIGHT) * unit).round() as i32;
    let height = (HEIGHT * unit).round() as i32;
    let key = ((scale * SCALE_QUANTUM).round() as u32, look, width);
    let body = BODIES.with(|bodies| {
        bodies
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| raster_body(width, height, unit, look))
            .clone()
    });
    Some(ButtonPixels {
        body,
        body_size: Size::from((width, height)),
        label: label.buffer,
        label_size: label.size,
        label_left,
    })
}

fn raster_body(width: i32, height: i32, unit: f64, look: ButtonLook) -> MemoryRenderBuffer {
    let Some(mut pixmap) = Pixmap::new(width.max(1) as u32, height.max(1) as u32) else {
        return MemoryRenderBuffer::from_slice(
            &[0; 4],
            Fourcc::Abgr8888,
            (1, 1),
            1,
            Transform::Normal,
            None,
        );
    };
    let (w, h) = (width as f32, height as f32);
    let identity = tiny_skia::Transform::identity();
    let ring = unit as f32;
    if let Some(pill) = pill(ring / 2.0, ring / 2.0, w - ring, h - ring) {
        let (top, bottom) = look.fill();
        let mut fill = smooth_paint();
        if let Some(shader) = LinearGradient::new(
            tiny_skia::Point::from_xy(0.0, 0.0),
            tiny_skia::Point::from_xy(0.0, h),
            vec![
                GradientStop::new(0.0, rgb(top, 1.0)),
                GradientStop::new(1.0, rgb(bottom, 1.0)),
            ],
            SpreadMode::Pad,
            identity,
        ) {
            fill.shader = shader;
        }
        pixmap.fill_path(&pill, &fill, FillRule::Winding, identity, None);
        let mut edge = smooth_paint();
        edge.set_color(rgb(look.ring(), 1.0));
        let stroke = Stroke {
            width: ring,
            ..Stroke::default()
        };
        pixmap.stroke_path(&pill, &edge, &stroke, identity, None);
    }
    if let Some(highlight) = pill(ring * 1.5, ring * 1.5, w - ring * 3.0, h - ring * 3.0) {
        let mut paint = smooth_paint();
        if let Some(shader) = LinearGradient::new(
            tiny_skia::Point::from_xy(0.0, ring),
            tiny_skia::Point::from_xy(0.0, ring * 4.0),
            vec![
                GradientStop::new(0.0, Color::from_rgba8(255, 255, 255, 230)),
                GradientStop::new(1.0, Color::from_rgba8(255, 255, 255, 0)),
            ],
            SpreadMode::Pad,
            identity,
        ) {
            paint.shader = shader;
        }
        let stroke = Stroke {
            width: ring,
            ..Stroke::default()
        };
        pixmap.stroke_path(&highlight, &paint, &stroke, identity, None);
    }
    raster_badge(&mut pixmap, w, h, unit as f32);
    MemoryRenderBuffer::from_slice(
        pixmap.data(),
        Fourcc::Abgr8888,
        (width, height),
        1,
        Transform::Normal,
        None,
    )
}

/// The black circle at the right end with a white arrow pointing right.
fn raster_badge(pixmap: &mut Pixmap, width: f32, height: f32, unit: f32) {
    let radius = BADGE as f32 * unit / 2.0;
    let centre_x = width - PADDING_RIGHT as f32 * unit - radius;
    let centre_y = height / 2.0;
    let identity = tiny_skia::Transform::identity();
    if let Some(circle) = PathBuilder::from_circle(centre_x, centre_y, radius) {
        let mut paint = smooth_paint();
        paint.set_color(rgb([0x04, 0x04, 0x04], 1.0));
        pixmap.fill_path(&circle, &paint, FillRule::Winding, identity, None);
    }
    let half = ARROW as f32 * unit / 2.0;
    let arm = half * 0.58;
    let mut builder = PathBuilder::new();
    builder.move_to(centre_x - half * 0.58, centre_y);
    builder.line_to(centre_x + half * 0.58, centre_y);
    builder.move_to(centre_x + half * 0.58 - arm * 0.7, centre_y - arm * 0.7);
    builder.line_to(centre_x + half * 0.58, centre_y);
    builder.line_to(centre_x + half * 0.58 - arm * 0.7, centre_y + arm * 0.7);
    if let Some(arrow) = builder.finish() {
        let mut paint = smooth_paint();
        paint.set_color(Color::WHITE);
        let stroke = Stroke {
            width: ARROW_STROKE as f32 * unit,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        pixmap.stroke_path(&arrow, &paint, &stroke, identity, None);
    }
}

/// A capsule from four quarter circles drawn as cubic Béziers.
fn pill(x: f32, y: f32, width: f32, height: f32) -> Option<tiny_skia::Path> {
    const KAPPA: f32 = 0.552_284_8;
    let rect = Rect::from_xywh(x, y, width, height)?;
    let radius = rect.height() / 2.0;
    let handle = radius * KAPPA;
    let (left, top, right, bottom) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    let middle = top + radius;
    let mut builder = PathBuilder::new();
    builder.move_to(left + radius, top);
    builder.line_to(right - radius, top);
    builder.cubic_to(
        right - radius + handle,
        top,
        right,
        middle - handle,
        right,
        middle,
    );
    builder.cubic_to(
        right,
        middle + handle,
        right - radius + handle,
        bottom,
        right - radius,
        bottom,
    );
    builder.line_to(left + radius, bottom);
    builder.cubic_to(
        left + radius - handle,
        bottom,
        left,
        middle + handle,
        left,
        middle,
    );
    builder.cubic_to(
        left,
        middle - handle,
        left + radius - handle,
        top,
        left + radius,
        top,
    );
    builder.close();
    builder.finish()
}

fn rgb(color: [u8; 3], alpha: f32) -> Color {
    Color::from_rgba8(color[0], color[1], color[2], (alpha * 255.0).round() as u8)
}

/// A paint with antialiasing on, which every shape here wants.
fn smooth_paint() -> Paint<'static> {
    Paint {
        anti_alias: true,
        ..Paint::default()
    }
}
