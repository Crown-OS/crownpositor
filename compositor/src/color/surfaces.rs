//! Which surfaces have ever been given an image description.
//!
//! Only these can need converting, so a frame looks at them alone instead of
//! every surface on screen: a session where no client speaks colour
//! management pays nothing at all.

use protocols::color_management::{color_of, registry::Registry};
use smithay::{
    backend::renderer::element::Id,
    reexports::wayland_server::{Resource, Weak, protocol::wl_surface::WlSurface},
};

use crate::{
    color::pipeline::{OutputEncoding, SurfaceTransform, output_encoding},
    rendering::color::{ColorConversions, Conversion},
};

#[derive(Debug, Default)]
pub struct DescribedSurfaces(Vec<Weak<WlSurface>>);

impl DescribedSurfaces {
    pub fn track(&mut self, surface: &WlSurface) {
        self.0.retain(Weak::is_alive);
        if !self.0.iter().any(|tracked| tracked.id() == surface.id()) {
            self.0.push(surface.downgrade());
        }
    }

    /// What each surface's committed description needs this frame, against
    /// the output's encoding. A surface already in it is left out, so it
    /// draws as an undescribed one does. On an HDR output the undescribed
    /// surfaces convert too: they are SDR by definition, and the framebuffer
    /// no longer is.
    pub fn conversions(&self, output: &OutputEncoding) -> ColorConversions {
        let conversions = self
            .0
            .iter()
            .filter_map(|tracked| tracked.upgrade().ok())
            .filter_map(|surface| {
                let color = color_of(&surface)?;
                let transform = SurfaceTransform::for_description(&color.description, output)?;
                (!transform.is_passthrough(output)).then(|| {
                    let conversion = Conversion {
                        transform,
                        description: color.description.id().get(),
                    };
                    (Id::from_wayland_resource(&surface), conversion)
                })
            })
            .collect();
        let fallback = (!output.is_sdr()).then(|| {
            let srgb = Registry::new().intern(output_encoding());
            let transform = SurfaceTransform::for_description(&srgb, output)
                .expect("the SDR encoding always converts");
            Conversion {
                transform,
                description: 0,
            }
        });
        ColorConversions::new(conversions, fallback, *output)
    }
}
