//! Windows on a real `Shell`, each backed by a live client.

use std::{collections::HashMap, time::Duration};

use anyhow::Context;
use smithay::{
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Rectangle},
};
use spacecontrol::interaction::Release;

use super::{
    Fixture,
    clients::{Clients, Opening},
};
use crate::{
    layout::{Direction, LayoutOp, SnapZone, WorkspaceMode},
    shell::{
        morph::IconOrigin,
        tile::{Tile, WindowState},
        workspace::{Workspace, WorkspaceRef},
    },
    utils::id::WindowId,
};

/// What a window of the desk draws before it is given a size.
const OWN_SIZE: (i32, i32) = (400, 300);

pub(super) struct Desk {
    pub(super) clients: Clients,
    pub(super) fixture: Fixture,
    pub(super) output: Output,
    pub(super) surfaces: HashMap<WindowId, WlSurface>,
}

impl Desk {
    pub(super) fn new() -> anyhow::Result<Self> {
        let mut fixture = Fixture::new()?;
        let output = fixture.plug("DP-1", (1920, 1080));
        Ok(Self {
            clients: Clients::new()?,
            fixture,
            output,
            surfaces: HashMap::new(),
        })
    }

    pub(super) fn open(&mut self) -> anyhow::Result<WindowId> {
        let tile = self.clients.open(Opening {
            size: OWN_SIZE,
            min: (0, 0),
            max: (0, 0),
            floating: false,
            hung: false,
        })?;
        let (id, surface) = (tile.id(), tile.surface().clone());
        let location = self
            .fixture
            .shell
            .default_location()
            .context("no workspace")?;
        self.fixture.shell.insert_tile(tile, location);
        self.fixture.shell.focus_mapped(id, None);
        self.fixture.shell.refresh();
        self.surfaces.insert(id, surface);
        Ok(id)
    }

    pub(super) fn open_many(&mut self, count: usize) -> anyhow::Result<Vec<WindowId>> {
        (0..count).map(|_| self.open()).collect()
    }

    pub(super) fn close(&mut self, id: WindowId) -> anyhow::Result<()> {
        let surface = self.surfaces.remove(&id).context("no such window")?;
        self.clients.close(&surface)?;
        self.fixture.shell.refresh();
        Ok(())
    }

    pub(super) fn workspace(&self) -> anyhow::Result<&Workspace> {
        Ok(self.fixture.monitor(&self.output)?.active())
    }

    fn target(&self, id: WindowId) -> anyhow::Result<Rectangle<i32, Logical>> {
        let tile = self.fixture.shell.tile(id).context("no such window")?;
        Ok(tile.target())
    }

    fn minimize(&mut self, id: WindowId) -> anyhow::Result<()> {
        let area = self.workspace()?.output_area();
        self.fixture
            .shell
            .minimize_window(id, IconOrigin::bottom_of(area));
        self.fixture.shell.refresh();
        Ok(())
    }

    pub(super) fn fullscreen(&self) -> anyhow::Result<Vec<WindowId>> {
        Ok(self
            .workspace()?
            .tiles()
            .iter()
            .filter(|tile| tile.state() == WindowState::Fullscreen)
            .map(Tile::id)
            .collect())
    }

    fn top(&self) -> anyhow::Result<Option<WindowId>> {
        Ok(self.workspace()?.stacking_order().next().map(Tile::id))
    }

    pub(super) fn frames(&mut self, count: usize) {
        for _ in 0..count {
            self.fixture.shell.advance_output_animations(
                &self.output,
                Duration::ZERO,
                Some(1.0 / 60.0),
            );
        }
    }

    /// Whether the monitor still asks for frames ten seconds from now.
    pub(super) fn keeps_moving(&mut self) -> anyhow::Result<bool> {
        self.frames(600);
        Ok(self.fixture.monitor(&self.output)?.is_animating())
    }
}

#[test]
fn a_shortcut_leaves_one_fullscreen_window() -> anyhow::Result<()> {
    let mut desk = Desk::new()?;
    let windows = desk.open_many(2)?;
    for &window in &windows {
        desk.fixture.shell.focus_window(window);
        desk.fixture
            .shell
            .toggle_window_state(WindowState::Fullscreen);
        desk.fixture.shell.refresh();
    }

    assert_eq!(desk.fullscreen()?, vec![windows[1]]);
    let output = desk.fixture.monitor(&desk.output)?.id();
    let clicked = desk
        .fixture
        .shell
        .window_under_on(output, Point::<f64, Logical>::from((900.0, 500.0)))
        .map(|(id, _)| id);
    assert_eq!(clicked, Some(windows[1]));
    Ok(())
}

#[test]
fn a_window_that_starts_to_float_comes_to_the_top() -> anyhow::Result<()> {
    let mut desk = Desk::new()?;
    desk.fixture.shell.set_workspace_mode(WorkspaceMode::Tiling);
    let windows = desk.open_many(2)?;
    for window in [windows[1], windows[0]] {
        desk.fixture.shell.focus_window(window);
        desk.fixture.shell.toggle_floating();
        desk.fixture.shell.refresh();
        assert_eq!(desk.top()?, Some(window));
    }
    Ok(())
}

#[test]
fn a_snapped_window_comes_to_the_top() -> anyhow::Result<()> {
    for zone in [SnapZone::LeftHalf, SnapZone::RightHalf] {
        let mut desk = Desk::new()?;
        desk.fixture.shell.set_workspace_mode(WorkspaceMode::Tiling);
        let windows = desk.open_many(2)?;
        desk.fixture.shell.toggle_floating();
        desk.fixture.shell.focus_window(windows[0]);
        desk.fixture.shell.snap_focused(zone);
        desk.fixture.shell.refresh();

        assert_eq!(desk.top()?, Some(windows[0]), "{zone:?}");
    }
    Ok(())
}

#[test]
fn the_focused_window_stays_on_top_of_a_workspace_that_starts_to_float() -> anyhow::Result<()> {
    let mut desk = Desk::new()?;
    desk.fixture.shell.set_workspace_mode(WorkspaceMode::Tiling);
    let windows = desk.open_many(4)?;
    for &window in windows.iter().rev() {
        desk.fixture.shell.focus_window(window);
    }
    desk.fixture
        .shell
        .set_workspace_mode(WorkspaceMode::Floating);
    assert_eq!(desk.top()?, Some(windows[0]));

    let area = desk.workspace()?.output_area();
    desk.fixture
        .shell
        .minimize_window(windows[0], IconOrigin::bottom_of(area));
    assert_eq!(desk.workspace()?.focus(), Some(windows[1]));
    assert_eq!(desk.top()?, Some(windows[1]));

    desk.close(windows[1])?;
    assert_eq!(desk.workspace()?.focus(), Some(windows[2]));
    assert_eq!(desk.top()?, Some(windows[2]));
    Ok(())
}

#[test]
fn a_window_from_a_removed_workspace_stays_behind_the_focused_one() -> anyhow::Result<()> {
    let mut desk = Desk::new()?;
    desk.fixture
        .shell
        .set_workspace_mode(WorkspaceMode::Floating);
    desk.open()?;
    let removed = desk.workspace()?.id();
    let output = desk.fixture.monitor(&desk.output)?.id();
    desk.fixture.shell.create_workspace(output);
    desk.fixture.shell.switch_workspace(WorkspaceRef::Index(1));
    let focused = desk.open()?;
    desk.fixture.shell.remove_workspace(output, removed);

    assert_eq!(desk.workspace()?.len(), 2);
    assert_eq!(desk.workspace()?.focus(), Some(focused));
    assert_eq!(desk.top()?, Some(focused));
    Ok(())
}

#[test]
fn closing_a_window_does_not_focus_a_minimized_one() -> anyhow::Result<()> {
    let mut desk = Desk::new()?;
    let windows = desk.open_many(3)?;
    desk.fixture.shell.focus_window(windows[0]);
    desk.fixture.shell.focus_window(windows[1]);
    let area = desk.workspace()?.output_area();
    desk.fixture
        .shell
        .minimize_window(windows[1], IconOrigin::bottom_of(area));
    desk.fixture.shell.focus_window(windows[2]);
    desk.close(windows[2])?;

    assert_eq!(desk.workspace()?.focus(), Some(windows[0]));
    Ok(())
}

#[test]
fn moving_focus_skips_a_minimized_window() -> anyhow::Result<()> {
    let mut desk = Desk::new()?;
    desk.fixture.shell.set_workspace_mode(WorkspaceMode::Tiling);
    let windows = desk.open_many(3)?;
    desk.minimize(windows[1])?;
    desk.fixture.shell.focus_window(windows[0]);

    assert!(desk.fixture.shell.focus_direction(Direction::Right));
    assert_eq!(desk.workspace()?.focus(), Some(windows[2]));
    assert!(desk.fixture.shell.focus_direction(Direction::Left));
    assert_eq!(desk.workspace()?.focus(), Some(windows[0]));
    Ok(())
}

#[test]
fn moving_a_window_swaps_it_with_the_next_visible_one() -> anyhow::Result<()> {
    let mut desk = Desk::new()?;
    desk.fixture.shell.set_workspace_mode(WorkspaceMode::Tiling);
    let windows = desk.open_many(3)?;
    desk.minimize(windows[1])?;
    desk.fixture.shell.focus_window(windows[0]);
    let (left, right) = (desk.target(windows[0])?, desk.target(windows[2])?);

    assert!(desk.fixture.shell.move_focused(Direction::Right));
    desk.fixture.shell.refresh();
    assert_eq!(desk.target(windows[0])?, right);
    assert_eq!(desk.target(windows[2])?, left);
    Ok(())
}

#[test]
fn a_minimized_window_does_not_count_for_the_master_column() -> anyhow::Result<()> {
    let mut desk = Desk::new()?;
    desk.fixture.shell.set_workspace_mode(WorkspaceMode::Tiling);
    let windows = desk.open_many(2)?;
    desk.minimize(windows[0])?;

    let promote = LayoutOp::PromoteDemote(windows[1]);
    assert!(!desk.fixture.shell.apply_layout_op(promote));
    Ok(())
}

#[test]
fn a_carried_window_is_the_one_dropped_when_another_closes() -> anyhow::Result<()> {
    let mut desk = Desk::new()?;
    let windows = desk.open_many(3)?;
    desk.fixture.shell.toggle_overview();
    desk.frames(120);

    let carried = windows[1];
    let monitor = desk.fixture.monitor(&desk.output)?;
    let space = monitor.spacecontrol();
    let slot = (0..3)
        .find(|&index| space.window(index) == Some(carried))
        .context("not in the grid")?;
    let cell = space.grid()[slot];
    let start = cell.loc + Point::from((cell.size.w / 2.0, cell.size.h / 2.0));
    let id = monitor.id();
    let end = start + Point::from((0.0, 40.0));
    if let Some(monitor) = desk.fixture.shell.monitor_by_id_mut(id) {
        monitor.spacecontrol_mut().press(start);
        monitor.spacecontrol_mut().motion(end);
    }
    desk.close(windows[0])?;
    desk.frames(2);

    let space = desk
        .fixture
        .shell
        .monitor_by_id_mut(id)
        .context("monitor")?
        .spacecontrol_mut();
    let dropped = match space.release(end) {
        Release::Returned { window, .. } => space.window(window),
        other => anyhow::bail!("{other:?}"),
    };
    assert_eq!(dropped, Some(carried));
    Ok(())
}

#[test]
fn focusing_the_focused_window_again_puts_it_on_top() -> anyhow::Result<()> {
    let mut desk = Desk::new()?;
    desk.fixture
        .shell
        .set_workspace_mode(WorkspaceMode::Floating);
    let focused = desk.open()?;
    let above = desk.clients.open(Opening {
        size: (400, 300),
        min: (0, 0),
        max: (0, 0),
        floating: false,
        hung: false,
    })?;
    let above_id = above.id();
    let location = desk.fixture.shell.default_location().context("workspace")?;
    desk.fixture.shell.insert_tile(above, location);
    desk.fixture.shell.focus_mapped(above_id, Some(false));
    let top = |desk: &Desk| anyhow::Ok(desk.workspace()?.stacking_order().next().map(Tile::id));
    assert_eq!(desk.workspace()?.focus(), Some(focused));
    assert_eq!(top(&desk)?, Some(above_id));

    let changed = desk.fixture.shell.focus_window(focused);
    assert!(!changed, "the focus was already there");
    assert_eq!(top(&desk)?, Some(focused));
    Ok(())
}

#[test]
fn a_press_in_the_overview_picks_the_pressed_window_when_another_closes() -> anyhow::Result<()> {
    let mut desk = Desk::new()?;
    let windows = desk.open_many(3)?;
    desk.fixture.shell.toggle_overview();
    desk.frames(120);

    let monitor = desk.fixture.monitor(&desk.output)?;
    let id = monitor.id();
    let cell = monitor.spacecontrol().grid()[1];
    let pressed = monitor.spacecontrol().window(1);
    assert_eq!(pressed, Some(windows[1]));
    let at = cell.loc + Point::from((cell.size.w / 2.0, cell.size.h / 2.0));
    if let Some(monitor) = desk.fixture.shell.monitor_by_id_mut(id) {
        monitor.spacecontrol_mut().press(at);
    }
    desk.close(windows[0])?;
    desk.frames(2);

    let monitor = desk
        .fixture
        .shell
        .monitor_by_id_mut(id)
        .context("monitor")?;
    if let Release::Click(spacecontrol::interaction::Target::Window(index)) =
        monitor.spacecontrol_mut().release(at)
    {
        assert_eq!(monitor.spacecontrol().window(index), pressed);
    }
    Ok(())
}

#[test]
fn a_client_that_never_answers_does_not_hold_the_layout() -> anyhow::Result<()> {
    let mut desk = Desk::new()?;
    if desk.workspace()?.mode() == WorkspaceMode::Floating {
        desk.fixture.shell.toggle_workspace_mode();
    }
    let first = desk.open()?;
    let alone = desk.fixture.shell.tile(first).context("first")?.target();
    let tile = desk.clients.open(Opening {
        size: (400, 300),
        min: (0, 0),
        max: (0, 0),
        floating: false,
        hung: true,
    })?;
    let hung = tile.id();
    let location = desk.fixture.shell.default_location().context("workspace")?;
    desk.fixture.shell.insert_tile(tile, location);
    desk.fixture.shell.refresh();

    let beside = desk.fixture.shell.tile(first).context("first")?.target();
    assert!(beside.size.w < alone.size.w, "the layout waits for {hung}");
    desk.open()?;
    std::thread::sleep(Duration::from_millis(350));
    desk.fixture.shell.refresh();
    let waiting = desk
        .fixture
        .shell
        .transactions
        .iter()
        .filter(|transaction| !transaction.expired(std::time::Instant::now()))
        .count();
    assert_eq!(waiting, 0);
    assert!(!desk.keeps_moving()?);
    Ok(())
}

fn restore_after_a_switch_to_floating(state: WindowState) -> anyhow::Result<()> {
    let mut desk = Desk::new()?;
    desk.fixture.shell.set_workspace_mode(WorkspaceMode::Tiling);
    let window = desk.open()?;
    desk.fixture.shell.toggle_window_state(state);
    desk.fixture.shell.refresh();
    desk.clients.settle()?;

    desk.fixture
        .shell
        .set_workspace_mode(WorkspaceMode::Floating);
    desk.fixture.shell.refresh();
    let tile = desk.fixture.shell.tile(window).context("window")?;
    assert_eq!(tile.state(), state);

    desk.fixture.shell.toggle_window_state(state);
    desk.fixture.shell.refresh();
    let tile = desk.fixture.shell.tile(window).context("window")?;
    assert!(tile.state().is_floating(), "{:?}", tile.state());
    assert_eq!(tile.content_size(), OWN_SIZE.into());
    Ok(())
}

#[test]
fn a_maximized_window_restores_floating_on_a_floating_workspace() -> anyhow::Result<()> {
    restore_after_a_switch_to_floating(WindowState::Maximized)
}

#[test]
fn a_fullscreen_window_restores_floating_on_a_floating_workspace() -> anyhow::Result<()> {
    restore_after_a_switch_to_floating(WindowState::Fullscreen)
}

#[test]
fn a_tiled_window_floats_at_its_own_size_when_the_workspace_does() -> anyhow::Result<()> {
    let mut desk = Desk::new()?;
    desk.fixture.shell.set_workspace_mode(WorkspaceMode::Tiling);
    let window = desk.open()?;
    desk.clients.settle()?;
    desk.fixture
        .shell
        .set_workspace_mode(WorkspaceMode::Floating);
    desk.fixture.shell.refresh();

    let tile = desk.fixture.shell.tile(window).context("window")?;
    assert_eq!(tile.content_size(), OWN_SIZE.into());
    Ok(())
}

#[test]
fn a_window_that_opens_fullscreen_restores_floating_on_a_floating_workspace() -> anyhow::Result<()>
{
    let mut desk = Desk::new()?;
    desk.fixture
        .shell
        .set_workspace_mode(WorkspaceMode::Floating);
    let mut tile = desk.clients.open(Opening {
        size: OWN_SIZE,
        min: (0, 0),
        max: (0, 0),
        floating: false,
        hung: false,
    })?;
    tile.set_state(WindowState::Fullscreen);
    let window = tile.id();
    let location = desk.fixture.shell.default_location().context("workspace")?;
    desk.fixture.shell.insert_tile(tile, location);
    assert_eq!(desk.fullscreen()?, vec![window]);

    desk.fixture.shell.restore_window(window);
    let tile = desk.fixture.shell.tile(window).context("window")?;
    assert!(tile.state().is_floating(), "{:?}", tile.state());
    Ok(())
}

#[test]
fn a_window_that_floated_restores_tiled_on_a_tiling_workspace() -> anyhow::Result<()> {
    for state in [WindowState::Maximized, WindowState::Fullscreen] {
        let mut desk = Desk::new()?;
        desk.fixture
            .shell
            .set_workspace_mode(WorkspaceMode::Floating);
        let window = desk.open()?;
        desk.fixture.shell.toggle_window_state(state);
        desk.fixture.shell.set_workspace_mode(WorkspaceMode::Tiling);
        let tile = desk.fixture.shell.tile(window).context("window")?;
        assert_eq!(tile.state(), state);

        desk.fixture.shell.toggle_window_state(state);
        let tile = desk.fixture.shell.tile(window).context("window")?;
        assert!(tile.state().is_tiled(), "{:?}", tile.state());
    }
    Ok(())
}

#[test]
fn the_float_shortcut_does_not_tile_a_window_on_a_floating_workspace() -> anyhow::Result<()> {
    let mut desk = Desk::new()?;
    desk.fixture
        .shell
        .set_workspace_mode(WorkspaceMode::Floating);
    let window = desk.open()?;

    assert!(!desk.fixture.shell.toggle_floating());
    let tile = desk.fixture.shell.tile(window).context("window")?;
    assert!(tile.state().is_floating(), "{:?}", tile.state());
    Ok(())
}
