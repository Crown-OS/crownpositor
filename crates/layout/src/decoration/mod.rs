//! Where a window's frame sits relative to the window itself.
//!
//! The frame is *outside* the client area:
//! a decorated window's rect is the titlebar and rim plus the surface, and the client is
//! configured with what is left. Two rects therefore exist for every tile, and
//! confusing them is the whole bug surface of server-side decoration — so the
//! conversion lives here, in one place, with no renderer and no `WlSurface`
//! anywhere near it.

pub mod menu_layout;

use std::cell::Cell;

use smithay::{
    backend::renderer::{element::Id, utils::CommitCounter},
    reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::ResizeEdge,
    utils::{Logical, Point, Rectangle, Size},
};

/// The render elements one window's frame is built from.
///
/// Their ids are generated once per window and kept: regenerating them per
/// frame would have the damage tracker treat every frame's decoration as a
/// brand new element and repaint the whole frame continuously.
#[derive(Debug, Clone)]
pub struct DecorationIds {
    /// The blurred glass behind the titlebar.
    pub glass: Id,
    /// The tinted panel and its controls.
    pub panel: Id,
    /// The hairline around the whole window.
    pub border: Id,
}

impl Default for DecorationIds {
    fn default() -> Self {
        Self {
            glass: Id::new(),
            panel: Id::new(),
            border: Id::new(),
        }
    }
}

/// Tracks whether a frame's *pixels* changed, as opposed to its geometry.
///
/// Moving and resizing are the damage tracker's own job. What it cannot see is
/// a focus change or the pointer crossing a control, because those change only
/// the uniforms — so the frame reports a new commit exactly when the appearance
/// it was last drawn with no longer matches.
///
/// A `Cell` because the render pass holds a `&Tile`: the counter is per-window
/// bookkeeping for the renderer, not shell state anything else can observe.
#[derive(Debug, Default)]
pub struct DecorationCommit {
    appearance: Cell<Option<u64>>,
    commit: Cell<CommitCounter>,
}

impl DecorationCommit {
    /// The counter to report for a frame drawn with this appearance.
    pub fn get(&self, appearance: u64) -> CommitCounter {
        if self.appearance.get() != Some(appearance) {
            self.appearance.set(Some(appearance));
            let mut next = self.commit.get();
            next.increment();
            self.commit.set(next);
        }
        self.commit.get()
    }
}

/// Diameter of a window control, in logical pixels.
const CONTROL_DIAMETER: i32 = 16;
/// Centre-to-centre distance between two controls.
const CONTROL_PITCH: i32 = 26;
/// From the frame's right edge to the centre of the rightmost control.
const CONTROL_MARGIN: i32 = 15;
/// From the frame's left edge to the start of the title.
const LABEL_MARGIN: i32 = 16;
/// Clear space between the title and the first control.
const LABEL_GUTTER: i32 = 12;
/// Space between the title and the menu row, and between menu items.
const MENU_GUTTER: i32 = 14;

/// A titlebar control. The window controls sit at the right-hand end, left
/// to right in the order of [`Control::WINDOW`]; Back sits at the left-hand
/// end of an Android task window's titlebar.
///
/// The discriminants are the indices the titlebar shader draws its glyphs by,
/// so the picture and the hit test cannot disagree about which is which.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Control {
    Maximize,
    Minimize,
    Close,
    Back,
}

impl Control {
    pub const WINDOW: [Self; 3] = [Self::Maximize, Self::Minimize, Self::Close];

    pub fn index(self) -> usize {
        match self {
            Self::Maximize => 0,
            Self::Minimize => 1,
            Self::Close => 2,
            Self::Back => 3,
        }
    }
}

/// Which controls a titlebar carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlSet {
    /// Maximize, minimize and close.
    Window,
    /// Those, and Back for an Android task window.
    WithBack,
}

/// Where the pieces of a titlebar sit inside a window's frame.
///
/// Derived from the frame and the insets alone, so the renderer and the hit
/// test are looking at the same rectangles by construction rather than by two
/// people remembering the same constants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TitleBarLayout {
    bar: Rectangle<i32, Logical>,
    /// Centre of the leftmost window control.
    first_control: Point<i32, Logical>,
    /// Centre of the Back control, when the titlebar has one.
    back: Option<Point<i32, Logical>>,
}

impl TitleBarLayout {
    pub fn new(frame: Rectangle<i32, Logical>, insets: Insets, controls: ControlSet) -> Self {
        let bar = Rectangle::new(frame.loc, Size::from((frame.size.w, insets.top)));
        let rightmost = frame.loc.x + frame.size.w - CONTROL_MARGIN;
        let middle = frame.loc.y + insets.top / 2;

        Self {
            bar,
            first_control: Point::from((
                rightmost - CONTROL_PITCH * (Control::WINDOW.len() as i32 - 1),
                middle,
            )),
            back: match controls {
                ControlSet::Window => None,
                ControlSet::WithBack => Some(Point::from((frame.loc.x + CONTROL_MARGIN, middle))),
            },
        }
    }

    /// The same layout with the controls moved in from corners `radius`
    /// round, so the rightmost control, and Back at the left, keep the
    /// clearance they have from a straight edge.
    #[must_use]
    pub fn clear_of_corner(mut self, radius: f64) -> Self {
        let disc = f64::from(CONTROL_DIAMETER) / 2.0;
        let clearance = f64::from(CONTROL_MARGIN) - disc;
        let rise = radius - f64::from(self.first_control.y - self.bar.loc.y);
        if rise <= 0.0 {
            return self;
        }
        let reach = (radius - disc - clearance).max(0.0);
        let beside = (reach * reach - rise * rise).max(0.0).sqrt();
        let left = f64::from(self.bar.loc.x);
        let right = left + f64::from(self.bar.size.w);
        let rightmost = (right - radius + beside).floor() as i32;
        let close = self.first_control.x + CONTROL_PITCH * Control::Close.index() as i32;
        self.first_control.x -= (close - rightmost).max(0);
        let leftmost = (left + radius - beside).ceil() as i32;
        if let Some(back) = &mut self.back {
            back.x = back.x.max(leftmost);
        }
        self
    }

    pub fn bar(&self) -> Rectangle<i32, Logical> {
        self.bar
    }

    pub fn control_radius(&self) -> i32 {
        CONTROL_DIAMETER / 2
    }

    pub fn control_pitch(&self) -> i32 {
        CONTROL_PITCH
    }

    pub fn first_control_centre(&self) -> Point<i32, Logical> {
        self.first_control
    }

    /// Where `control` sits, if this titlebar has it.
    pub fn control_centre(&self, control: Control) -> Option<Point<i32, Logical>> {
        match control {
            Control::Back => self.back,
            window => {
                Some(self.first_control + Point::from((CONTROL_PITCH * window.index() as i32, 0)))
            }
        }
    }

    /// The clickable square around a control.
    ///
    /// Deliberately the full pitch wide rather than the disc's own diameter:
    /// the discs are small, and a hit target you have to aim at is a bad one.
    pub fn control_rect(&self, control: Control) -> Option<Rectangle<i32, Logical>> {
        let centre = self.control_centre(control)?;
        let half = CONTROL_PITCH / 2;
        Some(Rectangle::new(
            Point::from((centre.x - half, self.bar.loc.y)),
            Size::from((CONTROL_PITCH, self.bar.size.h)),
        ))
    }

    pub fn control_at(&self, point: Point<f64, Logical>) -> Option<Control> {
        Control::WINDOW
            .into_iter()
            .chain([Control::Back])
            .find(|control| {
                self.control_rect(*control)
                    .is_some_and(|rect| rect.to_f64().contains(point))
            })
    }

    /// Where the title starts, and how much room it has before the controls.
    pub fn label(&self) -> Rectangle<i32, Logical> {
        let start = self.back.map_or(self.bar.loc.x + LABEL_MARGIN, |back| {
            back.x + CONTROL_PITCH / 2 + LABEL_GUTTER
        });
        let end = self.first_control.x - CONTROL_PITCH / 2 - LABEL_GUTTER;
        Rectangle::new(
            Point::from((start, self.bar.loc.y)),
            Size::from(((end - start).max(0), self.bar.size.h)),
        )
    }

    /// Where the menu row starts, given how wide the title turned out.
    ///
    /// The title's width is measured, not assumed, so this takes it rather
    /// than guessing — and the row is whatever is left before the controls.
    pub fn menu(&self, label_width: i32) -> Rectangle<i32, Logical> {
        let label = self.label();
        let start = (label.loc.x + label_width + MENU_GUTTER).min(label.loc.x + label.size.w);
        Rectangle::new(
            Point::from((start, self.bar.loc.y)),
            Size::from(((label.loc.x + label.size.w - start).max(0), self.bar.size.h)),
        )
    }

    pub fn menu_gutter(&self) -> i32 {
        MENU_GUTTER
    }
}

/// The frame's band round the client on its left, right and bottom, so the
/// client sits inside the frame's glass with its corners concentric to it.
pub const FRAME_RIM: i32 = 4;

/// The band the decoration occupies along each edge of a window: the titlebar
/// on top and the rim on the other three. The resize band lies outside the
/// frame, so it changes neither rect — see [`resize_edge`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Insets {
    pub top: i32,
    /// Left, right and bottom alike.
    pub rim: i32,
}

impl Insets {
    pub const NONE: Self = Self { top: 0, rim: 0 };

    pub fn top(height: i32) -> Self {
        Self::framed(height, 0)
    }

    pub fn framed(top: i32, rim: i32) -> Self {
        Self {
            top: top.max(0),
            rim: rim.max(0),
        }
    }

    pub fn is_empty(self) -> bool {
        self.top == 0 && self.rim == 0
    }

    /// Where the client area starts inside a frame.
    pub fn content_offset(self) -> Point<i32, Logical> {
        Point::from((self.rim, self.top))
    }

    /// The client area inside a frame.
    ///
    /// Never smaller than a pixel: a window dragged down to nothing would
    /// otherwise be handed a zero or negative size, which no client can honour
    /// and the renderer must never be given.
    pub fn content(self, frame: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
        Rectangle::new(
            frame.loc + self.content_offset(),
            self.content_size(frame.size),
        )
    }

    /// The frame around a client area — the inverse of [`content`].
    ///
    /// This is the direction a client-driven size travels: the client says how
    /// big it wants to be, and the frame is that plus the decoration.
    ///
    /// [`content`]: Self::content
    pub fn frame(self, content: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
        Rectangle::new(
            content.loc - self.content_offset(),
            self.frame_size(content.size),
        )
    }

    /// The client size a frame of this size leaves room for.
    pub fn content_size(self, frame: Size<i32, Logical>) -> Size<i32, Logical> {
        Size::from((
            (frame.w - 2 * self.rim).max(1),
            (frame.h - self.top - self.rim).max(1),
        ))
    }

    /// The frame size a client of this size needs.
    pub fn frame_size(self, content: Size<i32, Logical>) -> Size<i32, Logical> {
        Size::from((content.w + 2 * self.rim, content.h + self.top + self.rim))
    }

    /// Whether an output-local point is in the titlebar band of `frame`.
    pub fn contains(self, frame: Rectangle<i32, Logical>, point: Point<f64, Logical>) -> bool {
        self.top > 0
            && Rectangle::new(frame.loc, Size::from((frame.size.w, self.top)))
                .to_f64()
                .contains(point)
    }
}

/// How far outside a floating window's frame its edges can still be grabbed.
///
/// The band is invisible and sits *outside* the frame, the way every desktop
/// with a thin border does it: inside, the pixels belong to the titlebar and
/// the client, and neither should lose a column to a resize handle.
pub const RESIZE_BAND: i32 = 8;
/// How far along an edge a corner still wins. A corner's own share of the band
/// is only `RESIZE_BAND` square, which is too small to hit on purpose.
const RESIZE_CORNER: i32 = 20;

/// Which edge of `frame` a point in its resize band grabs, if it is in the band
/// at all. A point inside the frame is not: that is the titlebar or the client.
pub fn resize_edge(
    frame: Rectangle<i32, Logical>,
    point: Point<f64, Logical>,
) -> Option<ResizeEdge> {
    let (left, top) = (frame.loc.x as f64, frame.loc.y as f64);
    let (right, bottom) = (left + frame.size.w as f64, top + frame.size.h as f64);
    let band = RESIZE_BAND as f64;
    let corner = RESIZE_CORNER as f64;

    let in_reach = point.x >= left - band
        && point.x < right + band
        && point.y >= top - band
        && point.y < bottom + band;
    if !in_reach || frame.to_f64().contains(point) {
        return None;
    }

    let horizontal = if point.x < left + corner {
        Some(ResizeEdge::Left)
    } else if point.x >= right - corner {
        Some(ResizeEdge::Right)
    } else {
        None
    };
    let vertical = if point.y < top + corner {
        Some(ResizeEdge::Top)
    } else if point.y >= bottom - corner {
        Some(ResizeEdge::Bottom)
    } else {
        None
    };

    // Near a corner on both axes means the corner. Otherwise the point is
    // outside the frame on exactly one axis, and that side is the edge.
    let outside_x = point.x < left || point.x >= right;
    let outside_y = point.y < top || point.y >= bottom;
    match (horizontal, vertical) {
        (Some(ResizeEdge::Left), Some(ResizeEdge::Top)) => Some(ResizeEdge::TopLeft),
        (Some(ResizeEdge::Right), Some(ResizeEdge::Top)) => Some(ResizeEdge::TopRight),
        (Some(ResizeEdge::Left), Some(ResizeEdge::Bottom)) => Some(ResizeEdge::BottomLeft),
        (Some(ResizeEdge::Right), Some(ResizeEdge::Bottom)) => Some(ResizeEdge::BottomRight),
        _ if outside_x => horizontal,
        _ if outside_y => vertical,
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    fn edge_at(x: f64, y: f64) -> Option<ResizeEdge> {
        resize_edge(rect(100, 100, 800, 600), Point::from((x, y)))
    }

    #[test]
    fn each_side_of_the_band_grabs_its_own_edge() {
        assert_eq!(edge_at(95.0, 400.0), Some(ResizeEdge::Left));
        assert_eq!(edge_at(903.0, 400.0), Some(ResizeEdge::Right));
        assert_eq!(edge_at(500.0, 95.0), Some(ResizeEdge::Top));
        assert_eq!(edge_at(500.0, 703.0), Some(ResizeEdge::Bottom));
    }

    #[test]
    fn a_corner_reaches_along_both_of_its_edges() {
        assert_eq!(edge_at(95.0, 95.0), Some(ResizeEdge::TopLeft));
        assert_eq!(edge_at(95.0, 110.0), Some(ResizeEdge::TopLeft));
        assert_eq!(edge_at(110.0, 95.0), Some(ResizeEdge::TopLeft));
        assert_eq!(edge_at(903.0, 695.0), Some(ResizeEdge::BottomRight));
        assert_eq!(edge_at(890.0, 703.0), Some(ResizeEdge::BottomRight));
    }

    #[test]
    fn the_inside_of_the_frame_is_not_the_band() {
        assert_eq!(edge_at(100.0, 100.0), None);
        assert_eq!(edge_at(500.0, 400.0), None);
        assert_eq!(edge_at(899.0, 699.0), None);
    }

    #[test]
    fn past_the_band_is_nothing() {
        assert_eq!(edge_at(91.0, 400.0), None);
        assert_eq!(edge_at(500.0, 708.0), None);
    }

    #[test]
    fn the_content_sits_below_the_titlebar() {
        let insets = Insets::top(36);
        assert_eq!(
            insets.content(rect(10, 20, 800, 600)),
            rect(10, 56, 800, 564)
        );
    }

    /// The pair has to round-trip, or a window grows or shrinks by the
    /// titlebar's height every time it changes state.
    #[test]
    fn frame_and_content_are_inverses() {
        let insets = Insets::top(36);
        let frame = rect(10, 20, 800, 600);
        assert_eq!(insets.frame(insets.content(frame)), frame);
    }

    #[test]
    fn no_decoration_leaves_the_rect_alone() {
        let frame = rect(10, 20, 800, 600);
        assert_eq!(Insets::NONE.content(frame), frame);
        assert_eq!(Insets::NONE.frame(frame), frame);
    }

    /// A window mid-animation can be shorter than its own titlebar.
    #[test]
    fn the_content_never_collapses_to_nothing() {
        let content = Insets::top(36).content(rect(0, 0, 100, 10));
        assert!(content.size.w >= 1 && content.size.h >= 1);
    }

    #[test]
    fn a_rim_insets_the_content_on_three_sides() {
        let insets = Insets::framed(36, 4);
        assert_eq!(
            insets.content(rect(10, 20, 800, 600)),
            rect(14, 56, 792, 560)
        );
        let frame = rect(10, 20, 800, 600);
        assert_eq!(insets.frame(insets.content(frame)), frame);
    }

    #[test]
    fn the_size_pair_round_trips_too() {
        let insets = Insets::top(36);
        let content = Size::from((800, 564));
        assert_eq!(insets.content_size(insets.frame_size(content)), content);
    }

    #[test]
    fn a_frame_only_reports_a_new_commit_when_its_appearance_changes() {
        let tracker = DecorationCommit::default();

        let first = tracker.get(1);
        assert_eq!(tracker.get(1), first, "same appearance, same commit");

        let second = tracker.get(2);
        assert_ne!(second, first, "a focus or hover change has to repaint");
    }

    #[test]
    fn every_frame_element_gets_its_own_id() {
        let ids = DecorationIds::default();
        let all = [&ids.glass, &ids.panel, &ids.border];
        for (index, id) in all.iter().enumerate() {
            for other in &all[index + 1..] {
                assert_ne!(id, other, "two elements sharing an id fight over damage");
            }
        }
    }

    #[test]
    fn the_controls_sit_at_the_right_hand_end_in_drawing_order() {
        let layout = TitleBarLayout::new(rect(0, 0, 800, 600), Insets::top(36), ControlSet::Window);

        let centres = Control::WINDOW.map(|control| layout.control_centre(control).map(|at| at.x));
        let [Some(maximize), Some(minimize), Some(close)] = centres else {
            panic!("a titlebar always has its window controls");
        };
        let centres = [maximize, minimize, close];
        assert!(
            centres[0] < centres[1] && centres[1] < centres[2],
            "maximize, minimize, close run left to right"
        );
        assert_eq!(centres[2], 800 - CONTROL_MARGIN, "close is the rightmost");
        assert_eq!(layout.first_control_centre().x, centres[0]);
    }

    #[test]
    fn a_corner_no_rounder_than_half_the_bar_leaves_the_controls_alone() {
        let layout =
            TitleBarLayout::new(rect(0, 0, 800, 600), Insets::top(36), ControlSet::WithBack);
        assert_eq!(layout.clear_of_corner(18.0), layout);
    }

    #[test]
    fn a_round_corner_keeps_the_close_control_as_clear_as_a_straight_edge() {
        let radius = 35.0;
        let layout = TitleBarLayout::new(rect(0, 0, 800, 600), Insets::top(36), ControlSet::Window)
            .clear_of_corner(radius);
        let Some(close) = layout.control_centre(Control::Close).map(|at| at.to_f64()) else {
            panic!("a titlebar always has its close control");
        };
        let corner = Point::<f64, Logical>::from((800.0 - radius, radius));
        let gap = radius
            - (close.x - corner.x).hypot(close.y - corner.y)
            - f64::from(CONTROL_DIAMETER) / 2.0;

        assert!(close.x < f64::from(800 - CONTROL_MARGIN));
        assert!(gap >= f64::from(CONTROL_MARGIN - CONTROL_DIAMETER / 2));
    }

    #[test]
    fn a_round_corner_keeps_back_as_clear_as_a_straight_edge() {
        let radius = 35.0;
        let layout =
            TitleBarLayout::new(rect(0, 0, 800, 600), Insets::top(36), ControlSet::WithBack)
                .clear_of_corner(radius);
        let Some(back) = layout.control_centre(Control::Back).map(|at| at.to_f64()) else {
            panic!("an Android titlebar has its Back control");
        };
        let corner = Point::<f64, Logical>::from((radius, radius));
        let gap = radius
            - (back.x - corner.x).hypot(back.y - corner.y)
            - f64::from(CONTROL_DIAMETER) / 2.0;

        assert!(back.x > f64::from(CONTROL_MARGIN));
        assert!(gap >= f64::from(CONTROL_MARGIN - CONTROL_DIAMETER / 2));
    }

    #[test]
    fn a_control_is_vertically_centred_in_the_bar() {
        let layout = TitleBarLayout::new(rect(0, 0, 800, 600), Insets::top(36), ControlSet::Window);
        assert_eq!(
            layout.control_centre(Control::Close).map(|at| at.y),
            Some(18)
        );
    }

    #[test]
    fn clicking_a_control_finds_it_and_only_it() {
        let layout = TitleBarLayout::new(rect(0, 0, 800, 600), Insets::top(36), ControlSet::Window);

        for control in Control::WINDOW {
            let centre = layout.control_centre(control).map(|at| at.to_f64());
            assert_eq!(centre.and_then(|at| layout.control_at(at)), Some(control));
        }
        assert_eq!(layout.control_centre(Control::Back), None);
        assert_eq!(
            layout.control_at((100.0, 18.0).into()),
            None,
            "in the title"
        );
        assert_eq!(
            layout.control_at((400.0, 90.0).into()),
            None,
            "below the bar"
        );
    }

    #[test]
    fn the_title_stops_short_of_the_controls() {
        let layout = TitleBarLayout::new(rect(0, 0, 800, 600), Insets::top(36), ControlSet::Window);
        let label = layout.label();
        let first = layout
            .control_rect(Control::Maximize)
            .map(|rect| rect.loc.x);

        assert_eq!(label.loc.x, LABEL_MARGIN);
        assert!(first.is_some_and(|first| label.loc.x + label.size.w <= first));
    }

    /// A window too narrow for both cannot be allowed to produce a negative
    /// width, which every rect consumer would then read as inverted.
    #[test]
    fn a_narrow_window_yields_an_empty_title_rather_than_a_negative_one() {
        let layout = TitleBarLayout::new(rect(0, 0, 60, 600), Insets::top(36), ControlSet::Window);
        assert_eq!(layout.label().size.w, 0);
        assert_eq!(layout.menu(200).size.w, 0);
    }

    #[test]
    fn the_menu_row_follows_the_measured_title() {
        let layout = TitleBarLayout::new(rect(0, 0, 800, 600), Insets::top(36), ControlSet::Window);
        let menu = layout.menu(64);

        assert_eq!(menu.loc.x, LABEL_MARGIN + 64 + MENU_GUTTER);
        assert!(menu.size.w > 0);
    }

    /// A title long enough to fill the bar leaves no menu row rather than one
    /// that overlaps the controls.
    #[test]
    fn an_overlong_title_squeezes_the_menu_out() {
        let layout = TitleBarLayout::new(rect(0, 0, 800, 600), Insets::top(36), ControlSet::Window);
        assert_eq!(layout.menu(10_000).size.w, 0);
    }

    #[test]
    fn back_sits_at_the_left_end_and_pushes_the_title_along() {
        let layout =
            TitleBarLayout::new(rect(0, 0, 800, 600), Insets::top(36), ControlSet::WithBack);
        let back = layout.control_centre(Control::Back);
        assert_eq!(back, Some(Point::from((CONTROL_MARGIN, 18))));
        assert_eq!(
            back.and_then(|at| layout.control_at(at.to_f64())),
            Some(Control::Back)
        );
        let back_rect = layout
            .control_rect(Control::Back)
            .map(|rect| rect.loc.x + rect.size.w);
        assert!(back_rect.is_some_and(|end| layout.label().loc.x > end));
        assert_eq!(
            layout.control_at((300.0, 18.0).into()),
            None,
            "in the title"
        );
    }

    #[test]
    fn the_band_answers_for_the_titlebar_only() {
        let insets = Insets::top(36);
        let frame = rect(0, 0, 800, 600);
        assert!(insets.contains(frame, (400.0, 10.0).into()));
        assert!(
            !insets.contains(frame, (400.0, 40.0).into()),
            "in the client"
        );
        assert!(
            !insets.contains(frame, (900.0, 10.0).into()),
            "past the edge"
        );
        assert!(!Insets::NONE.contains(frame, (400.0, 0.0).into()));
    }
}
