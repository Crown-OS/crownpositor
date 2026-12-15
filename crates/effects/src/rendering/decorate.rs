use super::blur::{Glass, ShadowPiece};
use smithay::{
    backend::renderer::{element::Id, utils::CommitCounter},
    utils::{Physical, Rectangle},
};
/// One piece of blurred glass to draw behind a surface.
///
/// A piece rather than a whole window because both blur protocols let a client
/// blur *part* of itself: a `wl_region` with a hole in it, or a shape built out
/// of several primitives, produces several of these.
#[derive(Debug, Clone)]
pub struct Backdrop {
    /// Stable across frames for the same piece of the same surface, or the
    /// damage tracker treats every frame's backdrop as a brand new element and
    /// repaints the window's area continuously.
    pub id: Id,
    /// Changes when the blur settings or the client's region do — everything
    /// else about this backdrop's pixels the damage tracker already sees.
    pub commit: CommitCounter,
    /// The rectangle to fill, in output-local physical coordinates.
    pub geometry: Rectangle<i32, Physical>,
    /// The rectangle the corner rounding is measured against: the whole
    /// window, so that pieces of one region round as one shape instead of each
    /// growing its own four corners.
    pub mask: Rectangle<i32, Physical>,
    pub radius: f32,
    /// What the glass is made of: its tint, its vibrancy and the width of the
    /// refractive rim along its edge.
    pub glass: Glass,
    pub alpha: f32,
    /// How much of the configured blur to apply, 0 to 1. Anything below the
    /// full strength is a blur being swiped in: the pyramid is run shallower
    /// and narrower rather than in full, so the radius grows with the gesture
    /// and a weak blur costs weak-blur work.
    pub strength: f32,
}

/// The rounded rectangle a piece of glass is cut from and lit as, in
/// output-local physical coordinates. Larger than the glass itself wherever the
/// glass is one part of a bigger shape, like a client's blur inside its frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Outline {
    pub rect: Rectangle<i32, Physical>,
    pub radius: f32,
}

/// A surface to be drawn over its own glass and cut with it once
/// (`composited_blur`).
#[derive(Debug, Clone)]
pub struct Glaze {
    /// The rounded rectangle the surface and its glass are cut by, whole and
    /// output-local. The surface is drawn as it is outside it.
    pub outline: Outline,
    /// The glass under it, or `None` when this frame has none to draw — the
    /// surface is then cut all the same, for its client painted it square.
    pub backdrop: Option<Backdrop>,
}

/// One blurred silhouette to draw underneath a surface, and the identity the
/// damage tracker knows it by.
#[derive(Debug, Clone)]
pub struct Shadow {
    pub id: Id,
    pub commit: CommitCounter,
    pub piece: ShadowPiece,
    pub alpha: f32,
}

/// How to draw one lock-screen clock glyph: bent, blurred, and maybe glass.
#[derive(Debug, Clone, PartialEq)]
pub struct GlyphDraw {
    /// Column-major: the element's own UV to the sprite's UV, which undoes
    /// the clock's warp.
    pub unwarp: [f32; 9],
    /// Blur radius in sprite UV units, per axis.
    pub reach: [f32; 2],
    /// Frosted glass showing the background through the glyph, whose sprite
    /// is then its coverage in white.
    pub glass: Option<GlyphGlass>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GlyphGlass {
    /// Stable for as long as the glyph's sprite lives.
    pub id: Id,
    /// Where the glyph's element draws, output-local.
    pub geometry: Rectangle<i32, Physical>,
    /// What the frost the pyramid saw is multiplied by to carry the
    /// darkening the glass wants, whatever darkening the pyramid lifted.
    pub frost_gain: f32,
    /// Physical pixels: the sigma of the gaussian the background is blurred
    /// by behind the glass.
    pub frost: f32,
    /// What the glass makes of the frost.
    pub face: lockscreen::clock::Glass,
    /// The sprite rows the glyph's top and baseline sit on.
    pub rows: [f32; 2],
    /// How deep the inner rim reaches, in sprite UV per axis.
    pub rim: [f32; 2],
}

impl GlyphDraw {
    /// Changes whenever the draw does.
    pub fn fingerprint(&self) -> u64 {
        let glass = self.glass.iter().flat_map(|glass| {
            [
                glass.frost_gain,
                glass.frost,
                glass.face.gain,
                glass.face.white,
                glass.face.top_shine,
            ]
            .into_iter()
            .chain(glass.rows)
            .chain(glass.rim)
        });
        self.unwarp
            .iter()
            .chain(&self.reach)
            .copied()
            .chain(glass)
            .fold(0xcbf2_9ce4_8422_2325, |hash, value| {
                (hash ^ u64::from(value.to_bits())).wrapping_mul(0x0100_0000_01b3)
            })
    }
}

/// How far a flooding piece has come.
#[derive(Debug, Clone)]
pub struct Flood {
    /// Stable while it floods, and not the piece's own: the desktop beneath
    /// draws the same wallpaper surfaces.
    pub id: Id,
    /// The output the water spreads across, output-local.
    pub output: Rectangle<i32, Physical>,
    /// Where it wells up, as a fraction of the output across and down.
    pub source: [f32; 2],
    /// `lockscreen`'s `Frame::flood`.
    pub level: f32,
}
