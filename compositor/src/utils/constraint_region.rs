//! Geometry for `zwp_confined_pointer_v1`: where a confined pointer may go.

use smithay::{
    utils::{Logical, Point, Size},
    wayland::compositor::RegionAttributes,
};

/// Halvings that find an edge to 1/256 of a pixel, the finest step a client
/// sees, even on the longest move that `wl_fixed` can carry.
const EDGE_SEARCH_STEPS: u32 = 32;

/// Whether a surface-local point is inside the constraint.
///
/// A constraint without a region covers the whole surface, and one with a
/// region is still clipped to the surface: the protocol intersects the two.
pub fn allows(
    region: Option<&RegionAttributes>,
    surface_size: Size<i32, Logical>,
    point: Point<f64, Logical>,
) -> bool {
    let on_surface = point.x >= 0.0
        && point.y >= 0.0
        && point.x < f64::from(surface_size.w)
        && point.y < f64::from(surface_size.h);
    on_surface && region.is_none_or(|region| region.contains(point.to_i32_floor()))
}

/// Where a confined pointer heading from `from` to `to` ends up.
///
/// A move that would leave the region goes up to the edge it hits and slides
/// along it instead of stopping dead, which is what makes a confined pointer
/// feel like it is against a wall rather than stuck to it.
pub fn confine(
    from: Point<f64, Logical>,
    to: Point<f64, Logical>,
    allowed: impl Fn(Point<f64, Logical>) -> bool,
) -> Point<f64, Logical> {
    let hit = last_allowed(from, to, &allowed);
    let slid = last_allowed(hit, (to.x, hit.y).into(), &allowed);
    last_allowed(slid, (slid.x, to.y).into(), &allowed)
}

/// The last allowed point of the straight way from `from` to `to`, or `from`
/// when there is none. A way that crosses several edges stops at one of them.
fn last_allowed(
    from: Point<f64, Logical>,
    to: Point<f64, Logical>,
    allowed: impl Fn(Point<f64, Logical>) -> bool,
) -> Point<f64, Logical> {
    if allowed(to) {
        return to;
    }

    let (mut inside, mut outside) = (from, to);
    for _ in 0..EDGE_SEARCH_STEPS {
        let middle = (inside + outside).downscale(2.0);
        if allowed(middle) {
            inside = middle;
        } else {
            outside = middle;
        }
    }
    inside
}

#[cfg(test)]
mod tests {
    use smithay::{utils::Rectangle, wayland::compositor::RectangleKind};

    use super::*;

    /// The largest distance that fits in one `wl_fixed`.
    const LONGEST_MOVE: f64 = 8_388_607.0;

    type RegionRect = (RectangleKind, (i32, i32, i32, i32));

    fn region(rects: &[RegionRect]) -> RegionAttributes {
        RegionAttributes {
            rects: rects
                .iter()
                .map(|(kind, (x, y, w, h))| {
                    (*kind, Rectangle::new((*x, *y).into(), (*w, *h).into()))
                })
                .collect(),
        }
    }

    fn surface() -> Size<i32, Logical> {
        Size::from((100, 100))
    }

    fn ring() -> RegionAttributes {
        region(&[
            (RectangleKind::Add, (0, 0, 100, 100)),
            (RectangleKind::Subtract, (25, 25, 50, 50)),
        ])
    }

    #[test]
    fn no_region_means_the_whole_surface() {
        assert!(allows(None, surface(), (0.0, 0.0).into()));
        assert!(allows(None, surface(), (99.5, 99.5).into()));
        assert!(
            !allows(None, surface(), (100.0, 50.0).into()),
            "the far edge is outside"
        );
        assert!(!allows(None, surface(), (-0.1, 50.0).into()));
    }

    #[test]
    fn a_region_is_clipped_to_the_surface() {
        let oversized = region(&[(RectangleKind::Add, (-50, -50, 400, 400))]);
        assert!(!allows(Some(&oversized), surface(), (150.0, 10.0).into()));
        assert!(allows(Some(&oversized), surface(), (10.0, 10.0).into()));
    }

    #[test]
    fn subtracted_rectangles_are_holes() {
        let ring = ring();
        assert!(allows(Some(&ring), surface(), (10.0, 10.0).into()));
        assert!(!allows(Some(&ring), surface(), (50.0, 50.0).into()));
    }

    #[test]
    fn a_move_inside_is_taken_whole() {
        let allowed = |p: Point<f64, Logical>| allows(None, surface(), p);
        let to = Point::from((60.0, 70.0));
        assert_eq!(confine((50.0, 50.0).into(), to, allowed), to);
    }

    #[test]
    fn a_long_move_ends_on_the_last_pixel_before_the_edge() {
        let allowed = |p: Point<f64, Logical>| allows(None, surface(), p);
        for (to, last_pixel) in [
            ((LONGEST_MOVE, 50.0), (99, 50)),
            ((-LONGEST_MOVE, 50.0), (0, 50)),
            ((50.0, LONGEST_MOVE), (50, 99)),
            ((50.0, -LONGEST_MOVE), (50, 0)),
        ] {
            let stopped = confine((50.0, 50.0).into(), to.into(), allowed);
            assert_eq!(stopped.to_i32_floor(), Point::from(last_pixel), "{to:?}");
        }
    }

    #[test]
    fn a_move_across_an_edge_slides_along_it() {
        let allowed = |p: Point<f64, Logical>| allows(None, surface(), p);
        let slid = confine((50.0, 50.0).into(), (150.0, 60.0).into(), allowed);
        assert_eq!(slid.to_i32_floor(), Point::from((99, 60)));
        assert_eq!(slid.y, 60.0, "the edge takes nothing from the other axis");
    }

    #[test]
    fn a_move_into_a_corner_stays_put() {
        let l_shape = region(&[
            (RectangleKind::Add, (0, 0, 50, 100)),
            (RectangleKind::Add, (0, 50, 100, 50)),
        ]);
        let allowed = |p: Point<f64, Logical>| allows(Some(&l_shape), surface(), p);
        assert_eq!(
            confine((49.0, 0.0).into(), (55.0, -5.0).into(), allowed).to_i32_floor(),
            Point::from((49, 0))
        );
        assert_eq!(
            confine((40.0, 40.0).into(), (60.0, 20.0).into(), allowed).to_i32_floor(),
            Point::from((49, 20)),
            "blocked sideways, still free to move up"
        );
    }

    #[test]
    fn a_move_into_a_hole_slides_along_the_side_it_hits() {
        let ring = ring();
        let allowed = |p: Point<f64, Logical>| allows(Some(&ring), surface(), p);
        for (from, last_pixel) in [
            ((10.0, 50.0), (24, 50)),
            ((10.0, 20.0), (24, 50)),
            ((20.0, 10.0), (50, 24)),
        ] {
            let stopped = confine(from.into(), (50.0, 50.0).into(), allowed);
            assert_eq!(stopped.to_i32_floor(), Point::from(last_pixel), "{from:?}");
        }
    }

    #[test]
    fn a_pointer_caught_in_a_hole_can_leave_it() {
        let ring = ring();
        let allowed = |p: Point<f64, Logical>| allows(Some(&ring), surface(), p);
        let caught = Point::from((50.0, 50.0));
        assert_eq!(confine(caught, (60.0, 60.0).into(), allowed), caught);

        let left = confine(caught, (150.0, 50.0).into(), allowed);
        assert_eq!(left.to_i32_floor(), Point::from((99, 50)));
    }
}
