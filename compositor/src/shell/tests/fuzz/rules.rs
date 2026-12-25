//! What must be true of the shell after every operation, and after it rests.

use std::{collections::HashMap, time::Instant};

use smithay::utils::{Logical, Rectangle};

use super::world::{Grab, World};
use crate::{
    layout::WorkspaceMode,
    shell::{
        Location,
        tile::{Tile, WindowState},
        transaction::Transaction,
        workspace::Workspace,
    },
    utils::id::{WindowId, WorkspaceId},
};

/// Gaps wider than the monitor leave an area with no room to show a window in.
const SMALLEST_AREA: i32 = 100;

pub struct Violation {
    pub rule: String,
    pub detail: String,
}

pub fn violation(rule: &str, detail: impl Into<String>) -> Violation {
    Violation {
        rule: rule.to_owned(),
        detail: detail.into(),
    }
}

impl World {
    pub fn check(&mut self) {
        let mut found = std::mem::take(&mut self.found);
        let shell = &self.fixture.shell;
        let mut fail = |rule: &str, detail: String| found.push(violation(rule, detail));

        let mut seen: HashMap<WindowId, WorkspaceId> = HashMap::new();
        for monitor in shell.monitors() {
            if monitor.active_index() >= monitor.workspaces().len()
                || monitor.previous_index() >= monitor.workspaces().len()
            {
                fail("active-index", monitor.config().name.clone());
            }
            if monitor.workspaces().len() > 16 {
                fail("too-many-workspaces", String::new());
            }
            if !monitor.is_swiping() && monitor.visible_workspaces().next().is_none() {
                fail("nothing-visible", format!("{:?}", monitor.switch()));
            }
            if monitor.is_swiping() && !self.swiping {
                fail(
                    "stuck-swipe",
                    format!("{} still follows a swipe that ended", monitor.config().name),
                );
            }
            for workspace in monitor.workspaces() {
                if workspace.output() != monitor.id() {
                    fail("workspace-output", format!("{}", workspace.id()));
                }
                for tile in workspace.tiles() {
                    if seen.insert(tile.id(), workspace.id()).is_some() {
                        fail("window-twice", format!("{}", tile.id()));
                    }
                    let expected = Location {
                        output: monitor.id(),
                        workspace: workspace.id(),
                    };
                    if shell.location(tile.id()) != Some(expected) {
                        fail("location", format!("{}", tile.id()));
                    }
                    if shell.window_id(tile.surface()) != Some(tile.id()) {
                        fail("surface-index", format!("{}", tile.id()));
                    }
                    let content = tile.content_size();
                    if !tile.is_minimized() && (content.w < 1 || content.h < 1) {
                        fail(
                            "empty-size",
                            format!("{:?} {:?} content {content:?}", tile.state(), tile.target()),
                        );
                    }
                    if tile
                        .configured_size()
                        .is_some_and(|size| size.w < 0 || size.h < 0)
                    {
                        fail("negative-configure", format!("{content:?}"));
                    }
                }
                self.check_workspace(workspace, &mut fail);
            }
        }
        if shell.shown_monitors().next().is_some()
            && (shell.focused_monitor().is_none() || shell.keyboard_monitor().is_none())
        {
            fail("no-focused-monitor", String::new());
        }
        if let Some(focus) = shell.focused_window_id()
            && shell.tile(focus).is_some_and(Tile::is_minimized)
        {
            fail("keyboard-on-minimized", format!("{focus}"));
        }
        self.found = found;
    }

    /// With nothing held, every spring lands within ten seconds, each viewport
    /// shows its active workspace, and no transaction outlives its deadline.
    pub fn check_rest(&mut self) {
        self.end_grab();
        if std::mem::take(&mut self.swiping) {
            self.fixture.shell.cancel_workspace_swipe();
        }
        self.fixture.shell.release_overview(true, 0.0);
        self.fixture.shell.close_overviews();
        self.fixture.shell.refresh();
        let mut frames = 0;
        while frames < 600
            && self
                .fixture
                .shell
                .monitors()
                .iter()
                .any(|monitor| monitor.is_animating())
        {
            self.frames(1);
            frames += 1;
        }
        let mut found = Vec::new();
        for monitor in self.fixture.shell.monitors() {
            if monitor.is_animating() {
                let why = format!(
                    "{} switch {} overlays {} overview {} strip {} tiles {}",
                    monitor.config().name,
                    monitor.is_switching(),
                    monitor.agent_overlays_animate(),
                    monitor.spacecontrol().is_active(),
                    monitor.window_control().is_active(),
                    monitor
                        .workspaces()
                        .iter()
                        .flat_map(|workspace| workspace.tiles())
                        .filter(|tile| !tile.anim().at_rest()
                            || tile.morph().is_some()
                            || tile.resize_blur().is_animating())
                        .count()
                );
                found.push(violation("never-rests", why));
            }
            let shown = monitor.switch().position();
            if (shown - monitor.active_index() as f64).abs() > 0.01 {
                found.push(violation(
                    "viewport-off-active",
                    format!("shows {shown}, active is {}", monitor.active_index()),
                ));
            }
            for tile in monitor.workspaces().iter().flat_map(|it| it.tiles()) {
                let drawn = tile.render_rect();
                let finite = [drawn.loc.x, drawn.loc.y, drawn.size.w, drawn.size.h]
                    .iter()
                    .all(|value| value.is_finite());
                if !finite {
                    found.push(violation("not-finite", format!("{drawn:?}")));
                }
                if tile.render_alpha() < 0.99 && !tile.is_minimized() {
                    found.push(violation(
                        "invisible-window",
                        format!("{} rests at alpha {}", tile.id(), tile.render_alpha()),
                    ));
                }
            }
        }
        let late = Instant::now() + Transaction::TIMEOUT;
        if self
            .fixture
            .shell
            .transactions
            .iter()
            .any(|transaction| !transaction.is_empty() && !transaction.expired(late))
        {
            found.push(violation("transaction-outlives-deadline", String::new()));
        }
        self.found.extend(found);
    }

    fn check_workspace(&self, workspace: &Workspace, fail: &mut impl FnMut(&str, String)) {
        let mut recent: Vec<WindowId> = workspace.recent_windows().collect();
        let mut held: Vec<WindowId> = workspace.tiles().iter().map(Tile::id).collect();
        recent.sort();
        held.sort();
        if recent != held {
            fail("focus-stack", format!("{recent:?} against {held:?}"));
        }
        if workspace
            .focus()
            .is_some_and(|focus| !workspace.contains(focus))
        {
            fail("focus-elsewhere", format!("{}", workspace.id()));
        }
        let shown: Vec<&Tile> = workspace
            .tiles()
            .iter()
            .filter(|tile| !tile.is_minimized())
            .collect();
        if let Some(focus) = workspace.focus()
            && workspace.tile(focus).is_some_and(Tile::is_minimized)
            && !shown.is_empty()
        {
            fail("workspace-focus-minimized", format!("{focus}"));
        }
        let fullscreen: Vec<WindowId> = shown
            .iter()
            .filter(|tile| tile.state() == WindowState::Fullscreen)
            .map(|tile| tile.id())
            .collect();
        if fullscreen.len() > 1 {
            fail("two-fullscreen", format!("{fullscreen:?}"));
        }
        if let (Some(under), Some(top)) = (
            workspace.fullscreen(),
            workspace.stacking_order().find(|tile| !tile.is_minimized()),
        ) && under != top.id()
        {
            fail(
                "fullscreen-hit-test",
                format!("{under} takes the clicks, {} is drawn on top", top.id()),
            );
        }
        if let Some(focus) = workspace.focus().and_then(|id| workspace.tile(id))
            && focus.state().floats_above()
            && let Some(top) = workspace
                .stacking_order()
                .find(|tile| tile.state().floats_above() && !tile.is_minimized())
            && top.id() != focus.id()
            && !self.unfocused.contains(&top.id())
        {
            fail(
                "focused-float-is-covered",
                format!("{} has the focus, {} is above it", focus.id(), top.id()),
            );
        }
        if workspace.mode() == WorkspaceMode::Floating {
            for tile in &shown {
                if tile.state().is_tiled() {
                    fail("tiled-on-floating", format!("{}", tile.id()));
                }
            }
        }
        let area = workspace.area();
        let inner = workspace.gaps().inner;
        let tiled: Vec<Rectangle<i32, Logical>> = shown
            .iter()
            .filter(|tile| tile.state().is_tiled())
            .map(|tile| tile.target())
            .collect();
        let roomy = area.size.h > (inner + 2) * tiled.len() as i32 && area.size.w > inner + 4;
        if roomy {
            for (index, rect) in tiled.iter().enumerate() {
                if !area.contains_rect(*rect) {
                    fail("tile-outside", format!("{rect:?} in {area:?}"));
                }
                if tiled[index + 1..].iter().any(|other| rect.overlaps(*other)) {
                    fail("tiles-overlap", format!("{tiled:?}"));
                }
            }
        }
        if area.size.w < SMALLEST_AREA || area.size.h < SMALLEST_AREA {
            return;
        }
        for tile in &shown {
            let held = matches!(&self.grab, Some(Grab::Resize { window, .. } | Grab::Move { window, .. }) if *window == tile.id());
            if !tile.state().is_floating() || held {
                continue;
            }
            let rect = tile.target();
            if rect.size.w >= 1 && rect.size.h >= 1 && !rect.overlaps(area) {
                fail("float-unreachable", format!("{rect:?} in {area:?}"));
            }
        }
    }
}
