//! One nested output: a slice of the host window with its own `Output`.
//!
//! `CROWN_NESTED_OUTPUTS=N` (1 to 4) splits the window into N side-by-side
//! viewports, named `winit-1` to `winit-N`, or `winit` when there is one.
//! `CROWN_NESTED_NAMES=eDP-1,HDMI-A-1` gives them connector names instead,
//! and `CROWN_NESTED_EDID` an identity (see [`super::edid`]).

use std::time::Duration;

use smithay::{
    backend::renderer::{
        damage::OutputDamageTracker, element::texture::TextureRenderBuffer, gles::GlesTexture,
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    utils::{Logical, Physical, Point, Rectangle, Transform},
};

use crate::{
    backend::winit::edid::NestedEdid,
    rendering::{blur::BlurCache, corners::CornerMemory, warp::WarpCanvases},
    shell::{
        monitor::{OutputDescriptor, Presence},
        output_kind::OutputKind,
    },
    state::DisabledHead,
};

use crownpositor_backend_winit::{REFRESH_RATE, window_to_layout};
pub use crownpositor_backend_winit::{mode_of, split_window, viewport_names};
/// Whether the shell has the viewport's output, and if not, why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connection {
    Connected,
    /// Switched off through output management; listed as a disabled head.
    Disabled,
    /// Unplugged: not listed at all.
    Disconnected,
}

pub struct Viewport {
    pub name: String,
    pub edid: NestedEdid,
    /// The last output the shell had for this viewport. Stale unless connected.
    pub output: Output,
    pub damage_tracker: OutputDamageTracker,
    pub blur: BlurCache,
    pub corners: CornerMemory,
    pub canvases: WarpCanvases,
    /// The viewport's last frame, kept between frames. Only a split window
    /// has one; it is created on the first render after a resize.
    pub target: Option<TextureRenderBuffer<GlesTexture>>,
    pub rect: Rectangle<i32, Physical>,
    pub dirty: bool,
    pub connection: Connection,
    /// Where the output was when it was last switched off or unplugged.
    pub last_position: Option<Point<i32, Logical>>,
}

impl Viewport {
    pub fn new(
        name: String,
        edid: NestedEdid,
        output: Output,
        rect: Rectangle<i32, Physical>,
        connection: Connection,
    ) -> Self {
        Self {
            name,
            edid,
            damage_tracker: OutputDamageTracker::from_output(&output),
            output,
            blur: BlurCache::default(),
            corners: CornerMemory::default(),
            canvases: WarpCanvases::default(),
            target: None,
            rect,
            dirty: true,
            connection,
            last_position: None,
        }
    }

    /// Starts over with the output the shell made for the same descriptor.
    pub fn reconnect(&mut self, output: Output) {
        let last_position = self.last_position;
        *self = Self::new(
            std::mem::take(&mut self.name),
            std::mem::take(&mut self.edid),
            output,
            self.rect,
            Connection::Connected,
        );
        self.last_position = last_position;
    }

    pub fn is_connected(&self) -> bool {
        self.connection == Connection::Connected
    }

    pub fn mode(&self) -> Mode {
        mode_of(self.rect.size)
    }

    pub fn descriptor(&self, transform: Transform) -> OutputDescriptor {
        descriptor(&self.name, &self.edid, self.mode(), transform)
    }

    pub fn disabled_head(&self) -> DisabledHead {
        DisabledHead {
            name: self.name.clone(),
            identity: self.edid.identity(&self.name),
            make: Some(self.edid.make.clone()),
            model: Some(self.edid.model.clone()),
            serial: self.edid.serial.clone(),
            physical_mm: (0, 0),
            modes: vec![self.mode()],
            preferred: Some(0),
            vrr_capable: false,
            kind: OutputKind::Nested,
            position: self.last_position,
        }
    }

    /// The layout point under `window_point`, for a monitor at `origin`.
    pub fn layout_point(
        &self,
        window_point: Point<f64, Physical>,
        origin: Point<i32, Logical>,
    ) -> Option<Point<f64, Logical>> {
        let scale = self.output.current_scale().fractional_scale();
        window_to_layout(window_point, self.rect, origin, scale)
    }
}
pub fn descriptor(
    name: &str,
    edid: &NestedEdid,
    mode: Mode,
    transform: Transform,
) -> OutputDescriptor {
    OutputDescriptor {
        name: name.to_owned(),
        physical: PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: edid.make.clone(),
            model: edid.model.clone(),
            serial_number: edid.serial.clone().unwrap_or_else(|| "Unknown".into()),
        },
        modes: vec![mode],
        preferred: Some(mode),
        current: mode,
        native_transform: transform,
        refresh_interval: Some(Duration::from_nanos(
            1_000_000_000_000 / REFRESH_RATE as u64,
        )),
        serial: edid.serial.clone(),
        edid: Some(edid.info()),
        presence: Presence::Shown,
        kind: OutputKind::Nested,
    }
}
