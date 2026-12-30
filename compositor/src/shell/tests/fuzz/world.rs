//! The shell under test: applies operations the way the input handlers and the
//! event loop do.

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use anyhow::Context;
use config::Config;
use crownos_config::schema::WorkspaceScope;
use crownpositor_shell::snapshot::SnapshotHandle;
use smithay::{
    output::{Mode, Output},
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel::ResizeEdge,
        wayland_server::protocol::wl_surface::WlSurface,
    },
    utils::{Logical, Point, Rectangle},
};

use super::{
    super::{
        Fixture, Head,
        clients::{Clients, Opening},
    },
    ops::{Kind, Op},
    rules::{Violation, violation},
};
use crate::{
    layout::{Direction, Gaps, LayoutOp, SnapZone, WorkspaceMode, placement},
    shell::{
        Location,
        closing::Farewell,
        monitor::Monitor,
        morph::IconOrigin,
        tile::{Tile, WindowState},
        workspace::{Workspace, WorkspaceRef},
    },
    utils::id::{OutputId, WindowId},
};

const FRAME: f32 = 1.0 / 60.0;
const NAMES: [&str; 3] = ["DP-1", "DP-2", "eDP-1"];
const SIZES: [(i32, i32); 5] = [
    (1920, 1080),
    (1280, 720),
    (3840, 2160),
    (640, 480),
    (1080, 1920),
];

pub enum Grab {
    Move {
        window: WindowId,
        grip: Point<f64, Logical>,
    },
    Resize {
        window: WindowId,
        edges: ResizeEdge,
        initial: Rectangle<i32, Logical>,
        from: Point<f64, Logical>,
    },
}

/// Where a window is, in terms that survive a replug.
#[derive(Debug)]
struct Place {
    output: String,
    index: usize,
    area: Rectangle<i32, Logical>,
    mode: WorkspaceMode,
    rect: Rectangle<i32, Logical>,
    state: WindowState,
}

pub struct World {
    pub(super) clients: Clients,
    pub(super) fixture: Fixture,
    pub(super) outputs: HashMap<&'static str, Output>,
    pub(super) surfaces: HashMap<WindowId, WlSurface>,
    pub(super) hung: HashSet<WindowId>,
    /// Opened without the focus: these cover the focused window on purpose.
    pub(super) unfocused: HashSet<WindowId>,
    pub(super) pointer: Point<f64, Logical>,
    pub(super) grab: Option<Grab>,
    pub(super) swiping: bool,
    pub(super) found: Vec<Violation>,
}

impl World {
    pub fn new() -> anyhow::Result<Self> {
        let mut fixture = Fixture::with_config(Config::default())?;
        let first = fixture.plug(NAMES[0], SIZES[0]);
        Ok(Self {
            clients: Clients::new()?,
            fixture,
            outputs: HashMap::from([(NAMES[0], first)]),
            surfaces: HashMap::new(),
            hung: HashSet::new(),
            unfocused: HashSet::new(),
            pointer: (100.0, 100.0).into(),
            grab: None,
            swiping: false,
            found: Vec::new(),
        })
    }

    fn windows(&self) -> Vec<WindowId> {
        let mut windows: Vec<_> = self.fixture.shell.tiles().map(Tile::id).collect();
        windows.sort();
        windows
    }

    fn pick(&self, choice: u32) -> Option<WindowId> {
        let windows = self.windows();
        (!windows.is_empty()).then(|| windows[choice as usize % windows.len()])
    }

    fn pick_output(&self, choice: u32) -> Option<Output> {
        let monitors = self.fixture.shell.monitors();
        (!monitors.is_empty()).then(|| monitors[choice as usize % monitors.len()].output().clone())
    }

    fn origin_for(&self, id: WindowId) -> IconOrigin {
        let area = self
            .fixture
            .shell
            .location(id)
            .and_then(|at| self.fixture.shell.workspace(at))
            .map(|workspace| workspace.output_area())
            .unwrap_or_default();
        IconOrigin::bottom_of(area)
    }

    fn open(&mut self, op: Op, floating: bool, hung: bool, hinted: bool) -> anyhow::Result<()> {
        let size = (
            [0, 1, 200, 640, 1200, 5000][op.a as usize % 6].max(1),
            [1, 40, 300, 480, 900, 5000][op.b as usize % 6],
        );
        let (min, max) = match (hinted, op.a / 7 % 4) {
            (false, _) => ((0, 0), (0, 0)),
            (true, 0) => ((3000, 2000), (0, 0)),
            (true, 1) => ((300, 300), (400, 400)),
            (true, 2) => ((1, 1), (1, 1)),
            (true, _) => ((640, 480), (640, 480)),
        };
        // What `State::map_pending` does.
        let mut tile = self.clients.open(Opening {
            size,
            min,
            max,
            floating,
            hung,
        })?;
        let Some(location) = self.fixture.shell.default_location() else {
            return Ok(());
        };
        let area = self
            .fixture
            .shell
            .workspace(location)
            .context("a default location")?
            .area();
        if floating {
            let centered = op.a.is_multiple_of(2);
            tile.set_centered(centered);
            let cascade = self.fixture.shell.next_cascade();
            tile.set_floating_rect(placement::initial_rect(
                tile.window().geometry().size,
                tile.insets(),
                area,
                centered.then_some(area),
                cascade,
            ));
        }
        match op.b / 7 % 9 {
            0 => tile.set_state(WindowState::Fullscreen),
            1 => tile.set_state(WindowState::Maximized),
            _ => {}
        }
        let (id, surface) = (tile.id(), tile.surface().clone());
        self.fixture.shell.insert_tile(tile, location);
        self.fixture
            .shell
            .focus_mapped(id, (op.b.is_multiple_of(5)).then_some(false));
        if op.b.is_multiple_of(5) {
            self.unfocused.insert(id);
        }
        self.surfaces.insert(id, surface);
        if hung {
            self.hung.insert(id);
        }
        Ok(())
    }

    /// `State::float_for_grab` and `State::begin_drag`, which the first motion
    /// of a drag runs.
    fn begin_drag(&mut self, id: WindowId) -> Option<Rectangle<i32, Logical>> {
        let shell = &mut self.fixture.shell;
        let on_its_monitor = shell.monitor_at(self.pointer).map(Monitor::id)
            == shell.location(id).map(|location| location.output);
        if !on_its_monitor {
            return None;
        }
        let origin = shell.output_origin_of(id).unwrap_or_default();
        let grip = self.pointer - origin.to_f64();
        let tile = shell.tile_mut(id)?;
        if !tile.state().is_floating() {
            let from = tile.target();
            if !tile.state().is_tiled() {
                tile.restore();
            }
            let restored = if tile.state().is_tiled() {
                from.size
            } else {
                tile.floating_rect().size
            };
            tile.set_floating_rect(placement::keep_grip(restored, from, grip));
            tile.set_state(WindowState::Floating);
            shell.lift_if_floating(id);
            shell.refresh();
        }
        let tile = shell.tile_mut(id)?;
        tile.follow_pointer();
        Some(tile.floating_rect())
    }

    pub(super) fn end_grab(&mut self) {
        match self.grab.take() {
            Some(Grab::Move { window, .. }) => {
                if let Some(tile) = self.fixture.shell.tile_mut(window) {
                    tile.release_pointer();
                }
                self.fixture.shell.release_snap(window);
                self.fixture.shell.refresh();
            }
            Some(Grab::Resize { window, .. }) => {
                if let Some(tile) = self.fixture.shell.tile_mut(window) {
                    tile.release_pointer();
                }
            }
            None => {}
        }
    }

    fn move_pointer(&mut self, op: Op) {
        let shell = &self.fixture.shell;
        let (w, h) = shell.shown_monitors().fold((1, 1), |(w, h), monitor| {
            let end = monitor.geometry().loc + monitor.geometry().size.to_point();
            (w.max(end.x), h.max(end.y))
        });
        let wanted = Point::<f64, Logical>::from((
            f64::from(op.a) / 9_999.0 * f64::from(w - 1),
            f64::from(op.b) / 9_999.0 * f64::from(h - 1),
        ));
        if shell.monitor_at(wanted).is_none() {
            return;
        }
        self.pointer = wanted;
        self.fixture.shell.focus_at(wanted);
        match &mut self.grab {
            Some(Grab::Move { window, grip }) => {
                *grip = self.fixture.shell.drag_floating(*window, wanted, *grip);
                self.fixture.shell.track_snap(*window, wanted);
            }
            Some(Grab::Resize {
                window,
                edges,
                initial,
                from,
            }) => {
                let delta = (wanted - *from).to_i32_round::<i32>();
                let mut rect = *initial;
                let (left, top) = (
                    crate::shell::grab::moves_left(*edges),
                    crate::shell::grab::moves_top(*edges),
                );
                if left {
                    rect.loc.x += delta.x;
                    rect.size.w -= delta.x;
                } else {
                    rect.size.w += delta.x;
                }
                if top {
                    rect.loc.y += delta.y;
                    rect.size.h -= delta.y;
                } else {
                    rect.size.h += delta.y;
                }
                let size = (rect.size.w.max(1), rect.size.h.max(1)).into();
                let rect = placement::fit_resize(rect, size, left, top);
                self.fixture.shell.resize_floating(*window, rect, *edges);
            }
            None => {}
        }
    }

    fn unplug(&mut self, name: &'static str) {
        if let Some(output) = self.outputs.remove(name) {
            self.fixture.unplug(&output);
        }
    }

    fn plug(&mut self, name: &'static str, size: (i32, i32)) {
        let output = self.fixture.plug_head(Head::physical(name, size));
        self.outputs.insert(name, output);
    }

    fn places(&self) -> HashMap<WindowId, Place> {
        let mut places = HashMap::new();
        for monitor in self.fixture.shell.monitors() {
            for (index, workspace) in monitor.workspaces().iter().enumerate() {
                for tile in workspace.tiles() {
                    places.insert(
                        tile.id(),
                        Place {
                            output: monitor.config().name.clone(),
                            index,
                            area: workspace.area(),
                            mode: workspace.mode(),
                            rect: tile.floating_rect(),
                            state: tile.state(),
                        },
                    );
                }
            }
        }
        places
    }

    fn replug(&mut self, op: Op) {
        let Some(output) = self.pick_output(op.a) else {
            return;
        };
        let Some((name, output)) = self
            .outputs
            .iter()
            .find(|(_, known)| **known == output)
            .map(|(name, output)| (*name, output.clone()))
        else {
            return;
        };
        self.fixture.shell.refresh();
        let Some(size) = output.current_mode().map(|mode| (mode.size.w, mode.size.h)) else {
            return;
        };
        // A window goes back to the first monitor it was carried off.
        let owned_by_another = !self.fixture.shell.migrated.is_empty();
        let modes_agree = self.modes_agree();
        let before = self.places();
        self.unplug(name);
        self.fixture.shell.refresh();
        self.plug(name, size);
        self.fixture.shell.refresh();
        let after = self.places();
        for id in before.keys().filter(|id| !after.contains_key(id)) {
            self.found
                .push(violation("replug-loses-window", format!("{id}")));
        }
        if owned_by_another {
            return;
        }
        // An empty workspace is dropped with its monitor, and the ones after it move up.
        let is_filled = |index: usize| {
            before
                .values()
                .any(|place| place.output == name && place.index == index)
        };
        for (id, was) in before.iter().filter(|(_, was)| was.output == name) {
            let Some(now) = after.get(id) else { continue };
            let moved_up = !(0..was.index).all(is_filled);
            let broken = if was.output != now.output {
                "replug-output"
            } else if was.index != now.index && !moved_up {
                "replug-index"
            } else if was.state != now.state
                && modes_agree
                && was.state != WindowState::Fullscreen
                && !(was.state.is_tiled() && was.mode.is_floating())
            {
                "replug-state"
            } else if was.rect != now.rect
                && was.area == now.area
                && was.area.contains_rect(was.rect)
                && !was.rect.is_empty()
            {
                "replug-rect"
            } else {
                continue;
            };
            self.found
                .push(violation(broken, format!("{id} was {was:?}, now {now:?}")));
        }
    }

    /// Whether workspaces merged into one another keep the windows' states.
    fn modes_agree(&self) -> bool {
        let modes = |monitor: &Monitor| -> Vec<WorkspaceMode> {
            monitor.workspaces().iter().map(Workspace::mode).collect()
        };
        let all: Vec<_> = self.fixture.shell.monitors().iter().map(modes).collect();
        all.iter()
            .flatten()
            .all(|mode| Some(mode) == all.first().and_then(|it| it.first()))
    }

    fn overview_let_go(&mut self) {
        use spacecontrol::interaction::{Release, Target};
        let shell = &mut self.fixture.shell;
        let Some((id, local)) = shell.overview_under(self.pointer) else {
            return;
        };
        let Some(monitor) = shell.monitor_by_id_mut(id) else {
            return;
        };
        match monitor.spacecontrol_mut().release(local) {
            Release::Click(Target::Window(index)) => {
                let window = monitor.spacecontrol().window(index);
                shell.close_linked_overviews(id);
                if let Some(window) = window {
                    shell.unminimize_in_place(window);
                    shell.focus_window(window);
                }
            }
            Release::Click(Target::Workspace(index)) => {
                shell.close_linked_overviews(id);
                shell.activate_index(id, index);
            }
            Release::Click(Target::NewWorkspace) => {
                shell.create_workspace(id);
                shell.resolve_linked_overviews(id);
            }
            Release::Click(Target::Close(index)) => {
                if let Some(workspace) = monitor.workspaces().get(index).map(|it| it.id()) {
                    shell.remove_workspace(id, workspace);
                }
                shell.resolve_linked_overviews(id);
            }
            Release::Dropped { window, workspace } => {
                let window = monitor.spacecontrol().window(window);
                let target = monitor.workspaces().get(workspace).map(|it| it.id());
                if let (Some(window), Some(workspace)) = (window, target) {
                    shell.move_tile(
                        window,
                        Location {
                            output: id,
                            workspace,
                        },
                    );
                }
                shell.resolve_linked_overviews(id);
            }
            Release::DroppedOnNew { .. } => {
                shell.create_workspace(id);
                shell.resolve_linked_overviews(id);
            }
            Release::Returned {
                window,
                from,
                velocity,
            } => monitor
                .spacecontrol_mut()
                .return_window(window, from, velocity),
            Release::Reordered { from, to, .. } => {
                shell.move_workspace(id, from, to);
                shell.resolve_linked_overviews(id);
            }
            Release::None => {}
        }
    }

    pub(super) fn frames(&mut self, count: usize) {
        let outputs: Vec<Output> = self
            .fixture
            .shell
            .monitors()
            .iter()
            .map(|monitor| monitor.output().clone())
            .collect();
        for _ in 0..count {
            for output in &outputs {
                self.fixture
                    .shell
                    .advance_output_animations(output, Duration::ZERO, Some(FRAME));
            }
        }
    }

    fn answer(&mut self) -> anyhow::Result<()> {
        for (surface, serial) in self.clients.settle()? {
            if let Some(id) = self.fixture.shell.window_id(&surface) {
                self.fixture.shell.ack_configure(id, serial);
            }
        }
        // What `handle_commit` does after each commit.
        for id in self.windows() {
            if self.hung.contains(&id) {
                continue;
            }
            if self
                .fixture
                .shell
                .tile_mut(id)
                .is_some_and(Tile::adopt_client_size)
            {
                self.fixture.shell.mark_dirty(id);
            }
        }
        Ok(())
    }

    pub fn apply(&mut self, op: Op) -> anyhow::Result<()> {
        let direction = [
            Direction::Left,
            Direction::Right,
            Direction::Up,
            Direction::Down,
        ][op.a as usize % 4];
        match op.kind {
            Kind::Open => self.open(op, false, false, false)?,
            Kind::OpenFloating => self.open(op, true, false, false)?,
            Kind::OpenHung => self.open(op, op.a.is_multiple_of(2), true, false)?,
            Kind::OpenHinted => self.open(op, op.b.is_multiple_of(2), false, true)?,
            Kind::Close => {
                if let Some(id) = self.pick(op.a) {
                    let surface = self.surfaces[&id].clone();
                    self.clients.close(&surface)?;
                }
            }
            Kind::CloseAnimated => {
                if let Some(id) = self.pick(op.a) {
                    let origin = self.origin_for(id);
                    let surface = self.surfaces[&id].clone();
                    self.fixture.shell.close_into(
                        id,
                        SnapshotHandle::new(0, |_| {}),
                        Farewell::Shrink(origin),
                    );
                    self.clients.close(&surface)?;
                }
            }
            Kind::Focus => {
                if let Some(id) = self.pick(op.a) {
                    self.fixture.shell.focus_window(id);
                }
            }
            Kind::FocusDirection => {
                let minimized: HashSet<WindowId> = self.minimized();
                self.fixture.shell.focus_direction(direction);
                if minimized != self.minimized() {
                    self.found.push(violation(
                        "focus-direction-restores-minimized",
                        "moving focus brought back a minimized window",
                    ));
                }
            }
            Kind::MoveDirection => {
                let before = self.visible_tiled_targets();
                let moved = self.fixture.shell.move_focused(direction);
                self.fixture.shell.refresh();
                if moved && before.len() > 1 && before == self.visible_tiled_targets() {
                    self.found.push(violation(
                        "move-direction-does-nothing",
                        "a move reported success and no window changed place",
                    ));
                }
            }
            Kind::ToggleFloating => {
                self.fixture.shell.toggle_floating();
            }
            Kind::ToggleFullscreen => {
                self.fixture
                    .shell
                    .toggle_window_state(WindowState::Fullscreen);
            }
            Kind::ToggleMaximized => {
                self.fixture
                    .shell
                    .toggle_window_state(WindowState::Maximized);
            }
            Kind::ClientFullscreen => {
                if let Some(id) = self.pick(op.a) {
                    self.fixture
                        .shell
                        .set_window_state(id, WindowState::Fullscreen);
                }
            }
            Kind::ClientMaximize => {
                if let Some(id) = self.pick(op.a) {
                    self.fixture
                        .shell
                        .set_window_state(id, WindowState::Maximized);
                }
            }
            Kind::ClientRestore => {
                if let Some(id) = self.pick(op.a) {
                    self.fixture.shell.restore_window(id);
                }
            }
            Kind::Snap => {
                let zone = [
                    SnapZone::LeftHalf,
                    SnapZone::RightHalf,
                    SnapZone::TopLeft,
                    SnapZone::BottomRight,
                    SnapZone::Maximize,
                ][op.a as usize % 5];
                self.fixture.shell.snap_focused(zone);
            }
            Kind::Minimize => {
                if let Some(id) = self.pick(op.a) {
                    let origin = self.origin_for(id);
                    self.fixture.shell.minimize_window(id, origin);
                }
            }
            Kind::Unminimize => {
                if let Some(id) = self.pick(op.a) {
                    let origin = self.origin_for(id);
                    self.fixture.shell.unminimize_window(id, origin);
                }
            }
            Kind::Switch => {
                self.fixture
                    .shell
                    .switch_workspace(WorkspaceRef::Index(op.a as usize % 5));
                self.fixture.shell.focus_keyboard_on_focused();
            }
            Kind::SwitchBy => {
                let target = match op.a % 3 {
                    0 => WorkspaceRef::Relative(1),
                    1 => WorkspaceRef::Relative(-1),
                    _ => WorkspaceRef::Previous,
                };
                self.fixture.shell.switch_workspace(target);
                self.fixture.shell.focus_keyboard_on_focused();
            }
            Kind::CreateWorkspace => {
                if let Some(id) = self.focused_output() {
                    self.fixture.shell.create_workspace(id);
                }
            }
            Kind::RemoveWorkspace => {
                if let Some(id) = self.focused_output()
                    && let Some(monitor) = self.fixture.shell.monitor_by_id(id)
                {
                    let index = op.a as usize % monitor.workspaces().len();
                    let workspace = monitor.workspaces()[index].id();
                    self.fixture.shell.remove_workspace(id, workspace);
                }
            }
            Kind::MoveWorkspace => {
                if let Some(id) = self.focused_output()
                    && let Some(monitor) = self.fixture.shell.monitor_by_id(id)
                {
                    let count = monitor.workspaces().len();
                    self.fixture.shell.move_workspace(
                        id,
                        op.a as usize % count,
                        op.b as usize % count,
                    );
                }
            }
            Kind::SendToWorkspace => {
                self.fixture.shell.move_focused_to_workspace(
                    WorkspaceRef::Index(op.a as usize % 4),
                    op.b.is_multiple_of(2),
                );
            }
            Kind::ToggleMode => {
                self.fixture.shell.toggle_workspace_mode();
            }
            Kind::Grow => {
                let step = f64::from(op.a) / 10_000.0 - 0.5;
                self.fixture.shell.apply_layout_op(LayoutOp::Grow(step));
            }
            Kind::Promote => {
                if let Some(id) = self.fixture.shell.focused_window_id() {
                    self.fixture
                        .shell
                        .apply_layout_op(LayoutOp::PromoteDemote(id));
                }
            }
            Kind::Plug => {
                let name = NAMES[op.a as usize % NAMES.len()];
                if !self.outputs.contains_key(name) {
                    self.plug(name, SIZES[op.b as usize % SIZES.len()]);
                }
            }
            Kind::Unplug => self.unplug(NAMES[op.a as usize % NAMES.len()]),
            Kind::Replug => {
                self.end_grab();
                self.replug(op);
            }
            Kind::ResizeOutput => {
                if let Some(output) = self.pick_output(op.a) {
                    let (w, h) = SIZES[op.b as usize % SIZES.len()];
                    if let Some(monitor) = self.fixture.shell.monitor_mut(&output) {
                        monitor.set_only_mode(Mode {
                            size: (w, h).into(),
                            refresh: 60_000,
                        });
                    }
                    self.fixture.shell.arrange_outputs();
                    self.fixture.shell.refresh_usable(&output);
                }
            }
            Kind::ScaleOutput => {
                if let Some(output) = self.pick_output(op.a) {
                    let scale = [0.5, 1.0, 1.25, 2.0, 3.0][op.b as usize % 5];
                    if let Some(monitor) = self.fixture.shell.monitor_mut(&output) {
                        monitor.set_scale(scale);
                    }
                    self.fixture.shell.arrange_outputs();
                    self.fixture.shell.refresh_usable(&output);
                }
            }
            Kind::PanelOnOutput => {
                if let Some(output) = self.pick_output(op.a)
                    && let Some(monitor) = self.fixture.shell.monitor_mut(&output)
                {
                    let size = monitor.geometry().size;
                    let bar = (op.b % 60) as i32;
                    monitor.set_usable(Rectangle::new(
                        (0, bar).into(),
                        (size.w, (size.h - bar).max(0)).into(),
                    ));
                }
            }
            Kind::Pointer => self.move_pointer(op),
            Kind::DragBegin => {
                self.end_grab();
                if let Some(window) = self.pick(op.a)
                    && let Some(rect) = self.begin_drag(window)
                    && let Some(origin) = self.fixture.shell.output_origin_of(window)
                {
                    let grip = self.pointer - origin.to_f64() - rect.loc.to_f64();
                    let grip = self.fixture.shell.drag_floating(window, self.pointer, grip);
                    self.grab = Some(Grab::Move { window, grip });
                }
            }
            Kind::ResizeBegin => {
                self.end_grab();
                if let Some(window) = self.pick(op.a)
                    && let Some(initial) = self.begin_drag(window)
                {
                    let edges = [
                        ResizeEdge::TopLeft,
                        ResizeEdge::BottomRight,
                        ResizeEdge::TopRight,
                        ResizeEdge::BottomLeft,
                    ][op.b as usize % 4];
                    self.fixture.shell.resize_floating(window, initial, edges);
                    self.grab = Some(Grab::Resize {
                        window,
                        edges,
                        initial,
                        from: self.pointer,
                    });
                }
            }
            Kind::DragEnd | Kind::ResizeEnd => self.end_grab(),
            Kind::Swipe => {
                if !self.fixture.shell.is_swiping_workspaces() {
                    self.fixture.shell.begin_workspace_swipe();
                }
                self.swiping = true;
                self.fixture
                    .shell
                    .update_workspace_swipe(f64::from(op.a) / 5_000.0 - 1.0);
            }
            Kind::SwipeEnd | Kind::SwipeCancel => {
                if std::mem::take(&mut self.swiping) && self.fixture.shell.is_swiping_workspaces() {
                    if op.kind == Kind::SwipeCancel {
                        self.fixture.shell.cancel_workspace_swipe();
                    } else {
                        self.fixture
                            .shell
                            .end_workspace_swipe(f64::from(op.a) / 1_000.0 - 5.0);
                    }
                }
            }
            Kind::OverviewToggle => self.fixture.shell.toggle_overview(),
            Kind::OverviewDrive => self
                .fixture
                .shell
                .drive_overview(f64::from(op.a) / 5_000.0 - 1.0),
            Kind::OverviewRelease => {
                self.fixture
                    .shell
                    .release_overview(op.a.is_multiple_of(3), f64::from(op.b) / 1_000.0 - 5.0);
            }
            Kind::OverviewMotion | Kind::OverviewPress => {
                self.move_pointer(op);
                let shell = &mut self.fixture.shell;
                if let Some((id, local)) = shell.overview_under(self.pointer)
                    && let Some(monitor) = shell.monitor_by_id_mut(id)
                {
                    monitor.spacecontrol_mut().motion(local);
                    if op.kind == Kind::OverviewPress {
                        monitor.spacecontrol_mut().press(local);
                    }
                }
            }
            Kind::OverviewLetGo => self.overview_let_go(),
            Kind::Frames => self.frames(1 + op.a as usize % 30),
            Kind::Scope => self.fixture.shell.set_workspace_scope(match op.a % 2 {
                0 => WorkspaceScope::Shared,
                _ => WorkspaceScope::PerMonitor,
            }),
            Kind::WindowToOutput => {
                if let (Some(id), Some(output)) = (self.pick(op.a), self.pick_output(op.b))
                    && let Some(target) = self.fixture.shell.monitor(&output).map(|it| it.id())
                {
                    self.fixture.shell.move_window_to_output(id, target);
                }
            }
            Kind::FocusedToOutput => {
                self.fixture.shell.move_focused_to_output(direction);
            }
            Kind::WorkspaceToOutput => {
                self.fixture.shell.move_workspace_to_output(direction);
            }
            Kind::Gaps => self.fixture.shell.set_gaps(Gaps {
                inner: [0, 8, 64, 255][op.a as usize % 4],
                outer: [0, 8, 64, 255][op.b as usize % 4],
            }),
            Kind::Settle => self.answer()?,
        }
        // What the event loop does after each dispatch.
        self.fixture.shell.refresh();
        Ok(())
    }

    fn focused_output(&self) -> Option<OutputId> {
        self.fixture
            .shell
            .focused_monitor()
            .map(|monitor| monitor.id())
    }

    fn minimized(&self) -> HashSet<WindowId> {
        self.fixture
            .shell
            .tiles()
            .filter(|tile| tile.is_minimized())
            .map(Tile::id)
            .collect()
    }

    fn visible_tiled_targets(&self) -> Vec<(WindowId, Rectangle<i32, Logical>)> {
        let Some(monitor) = self.fixture.shell.keyboard_monitor() else {
            return Vec::new();
        };
        let mut targets: Vec<_> = monitor
            .active()
            .tiles()
            .iter()
            .filter(|tile| tile.state().is_tiled() && !tile.is_minimized())
            .map(|tile| (tile.id(), tile.target()))
            .collect();
        targets.sort_by_key(|(id, _)| *id);
        targets
    }
}
