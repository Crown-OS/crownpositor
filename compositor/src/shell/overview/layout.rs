//! The layout an overview shows, cached against what it was solved from.
//!
//! Every workspace is laid out, not just the active one: a swipe across the
//! overview slides a neighbour's grid in, and it has to be somewhere already
//! for the slide to cost nothing but a different destination rectangle.
//!
//! Nothing about the layout changes while the overview animates — the windows
//! fly towards rectangles fixed the moment it opened — so it is solved once and
//! [`Fingerprint`] notices when that stops being true.

use smithay::utils::{Logical, Rectangle};

use spacecontrol::scene::{self, Canvas};

use super::SpaceControl;
use crate::{
    shell::monitor::Monitor,
    utils::id::{WindowId, WorkspaceId},
};

/// What the cached layout was computed from. When this changes the layout is
/// stale — a window opened, closed, resized, or the output did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Fingerprint {
    output: (i32, i32, i32, i32),
    usable: (i32, i32, i32, i32),
    workspaces: usize,
    agents: usize,
    active: usize,
    /// Every window's identity and size on every workspace, folded together.
    /// Order matters: a window raised above another re-reads the grid.
    windows: u64,
}

impl Fingerprint {
    fn of(monitor: &Monitor) -> Self {
        let geometry = Rectangle::from_size(monitor.geometry().size);
        let usable = monitor.usable();

        let windows = monitor
            .workspaces()
            .iter()
            .flat_map(|workspace| workspace.tiles())
            .fold(0xcbf2_9ce4_8422_2325, |hash, tile| {
                let size = tile.target().size;
                let mixed = tile.id().raw()
                    ^ (u64::from(size.w as u32) << 20)
                    ^ (u64::from(size.h as u32) << 40);
                (hash ^ mixed).wrapping_mul(0x1000_0000_01b3)
            });

        let corners =
            |rect: Rectangle<i32, Logical>| (rect.loc.x, rect.loc.y, rect.size.w, rect.size.h);

        Self {
            output: corners(geometry),
            usable: corners(usable),
            workspaces: monitor.workspaces().len(),
            agents: monitor.agent_tile_count(),
            active: monitor.active_index(),
            windows,
        }
    }
}

/// One workspace's thumbnails, all index-aligned.
#[derive(Debug, Default)]
pub(super) struct Page {
    pub(super) workspace: Option<WorkspaceId>,
    /// Where each window lands once the overview is fully open.
    pub(super) grid: Vec<Rectangle<f64, Logical>>,
    pub(super) windows: Vec<WindowId>,
    /// Where each window sits on the desktop, which is what a preview shrinks.
    pub(super) desktop: Vec<Rectangle<i32, Logical>>,
}

impl SpaceControl {
    /// How many slots the bar holds: the previews, the agent tiles and the '+'
    /// tile, which is gone once no workspace can be added.
    fn bar_slots(&self) -> usize {
        let (previews, agents, can_add) = self.bar_counts;
        previews + agents + usize::from(can_add)
    }

    /// Places the bar's slots for the current counts and scroll.
    pub(super) fn lay_bar(&mut self) {
        let (previews, _, can_add) = self.bar_counts;
        self.bar_furthest = scene::bar_scrolled(
            self.canvas,
            self.bar_slots(),
            scene::FIT_SLOTS,
            &self.metrics,
            self.bar_scroll,
            &mut self.bar,
        );
        self.bar_scroll = self.bar_scroll.clamp(0.0, self.bar_furthest);
        self.add = if can_add { self.bar.pop() } else { None };
        self.agent_slots = self.bar.split_off(previews.min(self.bar.len()));
    }

    /// Whether anything the grid and the bar were solved from has moved.
    ///
    /// Asked once per frame while the overview is on screen, before the
    /// overview is borrowed out of its monitor to [`resolve`], so a frame that
    /// changes nothing costs one hash and no more.
    ///
    /// [`resolve`]: Self::resolve
    pub fn is_stale(&self, monitor: &Monitor) -> bool {
        self.pages.is_empty() || Fingerprint::of(monitor) != self.fingerprint
    }

    /// Recomputes unconditionally — for when the model changed under a
    /// fingerprint that happens to match, such as a window moving workspace.
    pub fn resolve(&mut self, monitor: &Monitor) {
        // Only an overview already on screen glides: one opening flies its
        // windows in from the desktop instead.
        let before = match self.overview.is_open() {
            true => Some(self.flip.take().unwrap_or_else(|| self.snapshot())),
            false => None,
        };
        let held = self.held();
        self.fingerprint = Fingerprint::of(monitor);
        self.canvas = Canvas::new(
            Rectangle::from_size(monitor.geometry().size),
            monitor.usable(),
        );
        self.active = monitor.active_index();

        self.pages
            .resize_with(monitor.workspaces().len(), Page::default);

        for (workspace, page) in monitor.workspaces().iter().zip(&mut self.pages) {
            page.workspace = Some(workspace.id());
            page.windows.clear();
            page.desktop.clear();
            self.sizes.clear();
            for tile in workspace.tiles() {
                page.windows.push(tile.id());
                page.desktop.push(tile.target());
                self.sizes.push(tile.target().size);
            }
            scene::grid(self.canvas, &self.sizes, &self.metrics, &mut page.grid);
        }

        if let Some(held) = held {
            self.keep_holding(held);
        }

        let previews = monitor.workspaces().len();
        let agents = monitor.agent_tile_count();
        let grown = previews > self.bar_counts.0;
        self.bar_counts = (previews, agents, monitor.can_add_workspace());
        // A bar that opens shows the active workspace, and one that gained a
        // workspace shows it: the user is about to drop a window on it.
        let reveal = match (before.is_some(), grown) {
            (false, _) => Some(self.active),
            (true, true) => Some(previews - 1),
            (true, false) => None,
        };
        if let Some(index) = reveal {
            self.bar_scroll = scene::scroll_to_show(
                self.canvas,
                self.bar_slots(),
                scene::FIT_SLOTS,
                &self.metrics,
                index,
                self.bar_scroll,
            );
        }
        self.lay_bar();
        self.ids.ensure(self.bar.len());
        self.ids.ensure_agents(agents);
        self.windows_hover.resize(self.grid().len());
        self.workspaces_hover.resize(self.bar.len() + 1);
        self.making_room = None;

        if let Some(before) = before {
            self.glide_from(before);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fingerprint_notices_a_resized_window() {
        let a = Fingerprint {
            output: (0, 0, 1920, 1080),
            usable: (0, 32, 1920, 1048),
            workspaces: 2,
            agents: 0,
            active: 0,
            windows: 11,
        };
        assert_eq!(a, a);
        assert_ne!(a, Fingerprint { windows: 12, ..a });
        assert_ne!(a, Fingerprint { workspaces: 3, ..a });
        assert_ne!(a, Fingerprint { active: 1, ..a });
        assert_ne!(
            a,
            Fingerprint {
                usable: (0, 0, 1920, 1080),
                ..a
            }
        );
        assert_ne!(
            a,
            Fingerprint {
                output: (0, 0, 2560, 1080),
                ..a
            }
        );
    }
}
