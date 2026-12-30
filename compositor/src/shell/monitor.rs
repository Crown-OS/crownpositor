use std::time::Duration;

use smithay::{
    backend::renderer::element::Id as SurfaceId,
    output::{Mode, Output, PhysicalProperties, Scale},
    reexports::wayland_server::backend::GlobalId,
    utils::{Logical, Point, Rectangle, Size, Transform},
};

use config::{OutputSetting, OutputTransform, Vrr};
use crownos_config::schema::output_identity;

use spacecontrol::animations::spring::{Clock, SpringProfile};

use super::workspace_scope::MAX_WORKSPACES;
use crate::{
    color::output::OutputColor,
    layout::{Gaps, WorkspaceMode},
    shell::agent_view::{AgentView, ControlGlow, WAVE_SECONDS},
    shell::{chosen_placement::ChosenPlacement, output_kind::OutputKind},
    shell::{overview::SpaceControl, windowcontrol::WindowControl},
    shell::{
        workspace::{Workspace, WorkspaceRef},
        workspace_switch::{Edge, PAGE_GAP, WorkspaceSwitch},
    },
    utils::edid::EdidInfo,
    utils::id::{OutputId, WorkspaceId},
    utils::mode,
    utils::scale::closest_representable_scale,
};

/// Identity that survives unplug and replug.
///
/// Serial-first, because the kernel reassigns connector names across a docking
/// station replug and workspace restoration keys on this.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConnectorId(String);

impl ConnectorId {
    pub fn new(name: &str, make: &str, model: &str, serial: Option<&str>) -> Self {
        Self(output_identity(name, make, model, serial))
    }

    pub fn from_identity(identity: &str) -> Self {
        Self(identity.to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Everything a backend knows about a newly connected output.
///
/// Deliberately contains no `Output`: the backend cannot build one, so it cannot
/// produce an output the shell does not know about. Forgetting to register was
/// exactly the bug that made every layer surface disappear.
pub struct OutputDescriptor {
    pub name: String,
    pub physical: PhysicalProperties,
    pub modes: Vec<Mode>,
    pub preferred: Option<Mode>,
    pub current: Mode,
    /// Winit needs `Flipped180`; DRM passes the panel's native orientation.
    pub native_transform: Transform,
    pub serial: Option<String>,
    /// Present on KMS when the panel returned a parsable EDID. Carries the
    /// colorimetry and HDR capability that colour management needs, and the
    /// VRR floor below which refresh may not be stretched.
    pub edid: Option<EdidInfo>,
    pub presence: Presence,
    pub kind: OutputKind,
}

/// Whether the user can reach an output. A hidden one is laid out, rendered
/// and captured like any other, but the pointer, focus and rescued windows
/// never go there: it exists for windows nobody is meant to watch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    Shown,
    Hidden,
}

/// The live state of one output.
#[derive(Debug, Clone)]
pub struct OutputConfig {
    pub name: String,
    /// The identity settings are filed under now: the EDID identity, or the
    /// connector name while a twin is connected.
    pub connector: ConnectorId,
    /// What the EDID alone makes of this monitor.
    pub edid_identity: String,
    pub mode: Mode,
    pub preferred_mode: Option<Mode>,
    pub modes: Vec<Mode>,
    pub scale: Scale,
    pub transform: Transform,
    pub position: smithay::utils::Point<i32, Logical>,
    /// Overrides the compositor-wide default for workspaces created here.
    pub default_mode: Option<WorkspaceMode>,
    /// What the panel said about itself. See [`OutputDescriptor::edid`].
    pub edid: Option<EdidInfo>,
    /// When the panel may run at a variable refresh rate. Unset in the config
    /// means on demand.
    pub vrr: Vrr,
    pub presence: Presence,
    pub kind: OutputKind,
}

/// Logical size after scale and transform. The one place this arithmetic
/// lives, so validating a configuration that has not been applied yet cannot
/// disagree with the monitor that eventually holds it.
pub fn logical_size(
    mode: Size<i32, smithay::utils::Physical>,
    scale: f64,
    transform: Transform,
) -> Size<i32, Logical> {
    transform.transform_size(mode.to_f64().to_logical(scale).to_i32_round())
}

impl OutputConfig {
    pub fn logical_size(&self) -> Size<i32, Logical> {
        logical_size(
            self.mode.size,
            self.scale.fractional_scale(),
            self.transform,
        )
    }

    pub fn logical_geometry(&self) -> Rectangle<i32, Logical> {
        Rectangle::new(self.position, self.logical_size())
    }
}

/// The scale a monitor gets when it is asked for `scale`. Snapped to the
/// nearest 120th: `wp_fractional_scale_v1` can name no other, and a client told
/// 157/120 for an output drawn at 1.31 renders every buffer a hair off the size
/// it is drawn at.
pub fn usable_scale(scale: f64) -> f64 {
    closest_representable_scale(scale.clamp(0.1, 8.0))
}

/// What applying the config changed on a monitor.
#[must_use]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Applied {
    /// Whether the monitor moved or changed size.
    pub changed: bool,
    /// The mode it switched to, which the hardware still has to follow.
    pub mode: Option<Mode>,
}

pub struct Monitor {
    id: OutputId,
    output: Output,
    /// Needed to `remove_global` on unplug; dropping it leaks the `wl_output`.
    /// `None` only in tests, which build a monitor with no display behind it.
    global: Option<GlobalId>,
    config: OutputConfig,

    /// Ordered and never empty. Workspaces persist until removed explicitly:
    /// emptying one keeps it.
    workspaces: Vec<Workspace>,
    active: usize,
    previous: usize,
    /// Where the viewport actually is, which trails `active` by an animation
    /// and leads it during a swipe.
    switch: WorkspaceSwitch,

    /// `layer_map_for_output(..).non_exclusive_zone()`, output-local.
    usable: Rectangle<i32, Logical>,
    gaps: Gaps,
    /// What a workspace created on this output starts as. The output's own
    /// setting where it has one, the compositor default otherwise.
    default_mode: WorkspaceMode,
    /// Pinned by config; `None` lets `arrange_outputs` place it.
    fixed_position: Option<smithay::utils::Point<i32, Logical>>,
    chosen: ChosenPlacement,
    /// The mission-control overview on this output. Per-monitor, like the
    /// viewport: each screen opens and closes its own.
    spacecontrol: SpaceControl,
    /// The Alt+Tab strip, risen over this output's active workspace.
    window_control: WindowControl,
    color: OutputColor,
    /// An agent workspace the user watches here, or the Takeover leaving it.
    agent_view: Option<AgentView>,
    /// Suja keeps its layer mapped while hidden. Keep the elapsed time even
    /// after the wave ends so suggestion updates cannot restart it.
    suja: Option<(SurfaceId, f32)>,
    /// The glow while an agent acts on a window on this monitor.
    control_glow: Option<ControlGlow>,
    control_mark: Option<(crate::utils::id::WindowId, [i32; 4])>,
    /// How many agent workspace tiles Space Control shows after the previews.
    agent_tile_count: usize,
    /// The presentation times this monitor's springs stepped to.
    animation_clock: Clock,
    /// Whether a spring was still in motion after the last step.
    springs_in_motion: bool,
}

impl Monitor {
    pub fn new(
        id: OutputId,
        output: Output,
        global: Option<GlobalId>,
        config: OutputConfig,
        default_mode: WorkspaceMode,
        gaps: Gaps,
    ) -> Self {
        let default_mode = config.default_mode.unwrap_or(default_mode);
        let usable = Rectangle::from_size(config.logical_size());
        let hdr_capable = config.edid.as_ref().is_some_and(EdidInfo::supports_hdr);

        let mut monitor = Self {
            id,
            output,
            global,
            config,
            workspaces: Vec::new(),
            active: 0,
            previous: 0,
            switch: WorkspaceSwitch::new(0),
            usable,
            gaps,
            default_mode,
            fixed_position: None,
            chosen: ChosenPlacement::default(),
            spacecontrol: SpaceControl::new(),
            window_control: WindowControl::default(),
            color: OutputColor::new(hdr_capable),
            agent_view: None,
            suja: None,
            control_glow: None,
            control_mark: None,
            agent_tile_count: 0,
            animation_clock: Clock::new(),
            springs_in_motion: false,
        };
        monitor.add_workspace();
        monitor
    }

    pub fn id(&self) -> OutputId {
        self.id
    }

    pub fn output(&self) -> &Output {
        &self.output
    }

    pub fn take_global(&mut self) -> Option<GlobalId> {
        self.global.take()
    }

    pub fn config(&self) -> &OutputConfig {
        &self.config
    }

    pub fn config_mut(&mut self) -> &mut OutputConfig {
        &mut self.config
    }

    pub fn color(&self) -> &OutputColor {
        &self.color
    }

    pub fn color_mut(&mut self) -> &mut OutputColor {
        &mut self.color
    }

    pub fn geometry(&self) -> Rectangle<i32, Logical> {
        self.config.logical_geometry()
    }

    pub fn is_hidden(&self) -> bool {
        self.config.presence == Presence::Hidden
    }

    pub fn usable(&self) -> Rectangle<i32, Logical> {
        self.usable
    }

    pub fn workspaces(&self) -> &[Workspace] {
        &self.workspaces
    }

    pub fn workspaces_mut(&mut self) -> &mut [Workspace] {
        &mut self.workspaces
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn active(&self) -> &Workspace {
        &self.workspaces[self.active]
    }

    pub fn active_mut(&mut self) -> &mut Workspace {
        &mut self.workspaces[self.active]
    }

    pub fn workspace(&self, id: WorkspaceId) -> Option<&Workspace> {
        self.workspaces.iter().find(|ws| ws.id() == id)
    }

    pub fn workspace_mut(&mut self, id: WorkspaceId) -> Option<&mut Workspace> {
        self.workspaces.iter_mut().find(|ws| ws.id() == id)
    }

    pub fn index_of(&self, id: WorkspaceId) -> Option<usize> {
        self.workspaces.iter().position(|ws| ws.id() == id)
    }

    /// Appends a workspace from elsewhere, fitted to this monitor.
    pub(super) fn push_workspace(&mut self, mut workspace: Workspace) {
        workspace.set_output(self.id);
        workspace.set_area(
            shrink(self.usable, self.gaps.outer),
            Rectangle::from_size(self.config.logical_size()),
        );
        workspace.set_gaps(self.gaps);
        self.workspaces.push(workspace);
    }

    /// The empty workspace a monitor starts with, while it is still the only
    /// one: an adopted list may take its place.
    pub(super) fn lone_fresh_workspace(&self) -> Option<WorkspaceId> {
        match self.workspaces.as_slice() {
            [only] if only.is_empty() => Some(only.id()),
            _ => None,
        }
    }

    /// Empties the list. Only used while dismantling an unplugged monitor.
    pub(super) fn drain_workspaces(&mut self) -> Vec<Workspace> {
        self.active = 0;
        self.previous = 0;
        self.switch.snap_to(0);
        std::mem::take(&mut self.workspaces)
    }

    /// The workspace at `index`, appending fresh ones until it exists. A
    /// workspace appended at index `k` takes `linked_modes[k]` when there is
    /// one, so it matches the monitor it is linked to. An index past
    /// [`MAX_WORKSPACES`] gets the last workspace that fits.
    pub(super) fn ensure_workspace(
        &mut self,
        index: usize,
        linked_modes: &[WorkspaceMode],
    ) -> WorkspaceId {
        let index = index.min(MAX_WORKSPACES - 1);
        while self.workspaces.len() <= index {
            let mode = linked_modes
                .get(self.workspaces.len())
                .copied()
                .unwrap_or(self.default_mode);
            let workspace = self.fresh_workspace_in(mode);
            self.workspaces.push(workspace);
        }
        self.workspaces[index].id()
    }

    /// Appends empty workspaces until there are `count`. Never removes one.
    pub(super) fn pad_to(&mut self, count: usize, linked_modes: &[WorkspaceMode]) {
        if let Some(last) = count.checked_sub(1) {
            self.ensure_workspace(last, linked_modes);
        }
    }

    /// Gives each empty workspace the mode at its index in `linked_modes`.
    /// A workspace with windows keeps its own.
    pub(super) fn follow_modes(&mut self, linked_modes: &[WorkspaceMode]) {
        for (workspace, mode) in self.workspaces.iter_mut().zip(linked_modes) {
            if workspace.is_empty() {
                workspace.set_mode(*mode);
            }
        }
    }

    /// The tiling or floating mode of each workspace, in list order.
    pub fn workspace_modes(&self) -> Vec<WorkspaceMode> {
        self.workspaces.iter().map(Workspace::mode).collect()
    }

    /// Whether another workspace fits under [`MAX_WORKSPACES`].
    pub fn can_add_workspace(&self) -> bool {
        self.workspaces.len() < MAX_WORKSPACES
    }

    /// Appends a fresh workspace and returns its index, or `None` at
    /// [`MAX_WORKSPACES`].
    pub(super) fn add_workspace(&mut self) -> Option<usize> {
        if !self.can_add_workspace() {
            return None;
        }
        let workspace = self.fresh_workspace();
        self.workspaces.push(workspace);
        Some(self.workspaces.len() - 1)
    }

    /// Puts a fresh workspace first, unless there are [`MAX_WORKSPACES`]. Every
    /// index moves up one, and the viewport is the caller's to renumber.
    fn prepend_workspace(&mut self) {
        if !self.can_add_workspace() {
            return;
        }
        let workspace = self.fresh_workspace();
        self.workspaces.insert(0, workspace);
        self.active += 1;
        self.previous += 1;
    }

    fn fresh_workspace(&self) -> Workspace {
        self.fresh_workspace_in(self.default_mode)
    }

    fn fresh_workspace_in(&self, mode: WorkspaceMode) -> Workspace {
        let mut workspace = Workspace::new(self.id, mode, self.gaps);
        workspace.set_area(
            shrink(self.usable, self.gaps.outer),
            Rectangle::from_size(self.config.logical_size()),
        );
        workspace
    }

    /// Moves the workspace at `from` to `to`, shifting the ones between. The
    /// workspace on screen stays on screen, whatever its number becomes.
    pub(super) fn move_workspace(&mut self, from: usize, to: usize) -> bool {
        let last = self.workspaces.len().saturating_sub(1);
        if from > last || from == to {
            return false;
        }
        let active_id = self.workspaces[self.active].id();
        let previous_id = self.workspaces[self.previous].id();
        let workspace = self.workspaces.remove(from);
        self.workspaces.insert(to.min(last), workspace);
        self.active = self.index_of(active_id).unwrap_or(0);
        self.previous = self.index_of(previous_id).unwrap_or(self.active);
        self.switch.snap_to(self.active);
        true
    }

    pub(super) fn take_workspace(&mut self, id: WorkspaceId) -> Option<Workspace> {
        let index = self.index_of(id)?;
        let active_id = self.workspaces[self.active].id();
        let previous_id = self.workspaces[self.previous].id();
        let workspace = self.workspaces.remove(index);
        // Rebase by id so the workspace on screen stays on screen; only the
        // removed one's own slot falls back to the index it vacated.
        let last = self.workspaces.len().saturating_sub(1);
        self.active = self.index_of(active_id).unwrap_or(index.min(last));
        self.previous = self.index_of(previous_id).unwrap_or(self.active);
        self.switch.snap_to(self.active);
        Some(workspace)
    }

    // ---- the viewport ----

    pub fn spacecontrol(&self) -> &SpaceControl {
        &self.spacecontrol
    }

    pub fn spacecontrol_mut(&mut self) -> &mut SpaceControl {
        &mut self.spacecontrol
    }

    /// The overview and the monitor it is showing, borrowed together — the
    /// shape every caller needs, and the one the borrow checker will not let
    /// them build out of the two accessors above.
    pub fn with_spacecontrol<T>(
        &mut self,
        act: impl FnOnce(&mut SpaceControl, &Monitor) -> T,
    ) -> T {
        let mut overview = std::mem::take(&mut self.spacecontrol);
        let result = act(&mut overview, self);
        self.spacecontrol = overview;
        result
    }

    pub fn show_suja(&mut self, surface: &SurfaceId, visible: bool) {
        let same = self.suja.as_ref().is_some_and(|(s, _)| s == surface);
        if visible && !same {
            self.suja = Some((surface.clone(), 0.0));
        } else if !visible && same {
            self.suja = None;
        }
    }

    pub fn suja_surface(&self) -> Option<&SurfaceId> {
        self.suja.as_ref().map(|(surface, _)| surface)
    }

    pub fn suja_wave(&self) -> Option<(&SurfaceId, f32)> {
        let (surface, elapsed) = self.suja.as_ref()?;
        (*elapsed < WAVE_SECONDS).then_some((surface, *elapsed / WAVE_SECONDS))
    }

    pub fn wave_active(&self) -> bool {
        self.suja_wave().is_some()
            || (!self.spacecontrol.is_visible()
                && self
                    .agent_view
                    .as_ref()
                    .and_then(AgentView::wave_progress)
                    .is_some())
    }

    pub fn agent_view(&self) -> Option<&AgentView> {
        self.agent_view.as_ref()
    }

    pub fn agent_view_mut(&mut self) -> Option<&mut AgentView> {
        self.agent_view.as_mut()
    }

    pub fn set_agent_view(&mut self, view: Option<AgentView>) {
        self.agent_view = view;
    }

    /// The agent output shown in place of this monitor's own workspace.
    pub fn watched_agent_output(&self) -> Option<OutputId> {
        self.agent_view.as_ref().and_then(AgentView::agent_output)
    }

    pub fn agent_tile_count(&self) -> usize {
        self.agent_tile_count
    }

    pub(super) fn set_agent_tile_count(&mut self, count: usize) {
        self.agent_tile_count = count;
    }

    pub fn control_glow(&self) -> Option<&ControlGlow> {
        self.control_glow.as_ref()
    }

    pub fn mark_control(&mut self, id: crate::utils::id::WindowId, bounds: [i32; 4]) {
        let [x, y, w, h] = bounds;
        self.control_mark =
            (w > 0 && h > 0 && [x, y, w, h].iter().all(|v| v.unsigned_abs() <= 65536))
                .then_some((id, bounds));
    }

    pub fn control_mark(&self) -> Option<(crate::utils::id::WindowId, [i32; 4])> {
        self.control_mark
            .filter(|(id, _)| self.active().focus() == Some(*id))
    }

    pub fn agent_acted(&mut self, color: u32) {
        self.control_mark = None;
        match &mut self.control_glow {
            Some(glow) => glow.acted(color),
            None => self.control_glow = Some(ControlGlow::new(color)),
        }
    }

    pub(super) fn step_agent_overlays(&mut self, dt: f32) {
        if let Some((_, elapsed)) = &mut self.suja {
            *elapsed = (*elapsed + dt).min(WAVE_SECONDS);
        }
        if let Some(view) = &mut self.agent_view {
            view.step(dt);
            if view.is_done() {
                self.agent_view = None;
            }
        }
        if let Some(glow) = &mut self.control_glow {
            glow.step(dt);
            if glow.is_done() {
                self.control_glow = None;
                self.control_mark = None;
            }
        }
    }

    pub(super) fn agent_overlays_animate(&self) -> bool {
        self.agent_view
            .as_ref()
            .is_some_and(AgentView::is_animating)
            || self.control_glow.is_some()
            || self.suja_wave().is_some()
    }

    pub fn window_control(&self) -> &WindowControl {
        &self.window_control
    }

    pub fn window_control_mut(&mut self) -> &mut WindowControl {
        &mut self.window_control
    }

    pub fn switch(&self) -> &WorkspaceSwitch {
        &self.switch
    }

    pub fn switch_mut(&mut self) -> &mut WorkspaceSwitch {
        &mut self.switch
    }

    pub fn set_animation_profile(&mut self, profile: Option<SpringProfile>) {
        self.switch.set_profile(profile);
        self.spacecontrol.set_profile(profile);
        self.window_control.set_profile(profile);
    }

    /// Logical pixels from one workspace to the next while they slide past
    /// each other.
    pub fn page_stride(&self) -> f64 {
        (self.config.logical_size().w + PAGE_GAP) as f64
    }

    /// Every workspace with part of itself on screen and where to draw it,
    /// output-local, nearest the centre first.
    ///
    /// Only ever one entry once the viewport has settled, so the ordinary case
    /// costs the same as reading `active`.
    pub fn visible_workspaces(&self) -> impl Iterator<Item = (&Workspace, Point<f64, Logical>)> {
        let stride = self.page_stride();
        let workspaces = &self.workspaces;
        self.switch
            .visible(workspaces.len())
            .filter_map(move |(index, offset)| {
                Some((workspaces.get(index)?, Point::from((offset * stride, 0.0))))
            })
    }

    /// The seconds from the presentation time this monitor's springs last
    /// stepped to, to `target`.
    pub fn tick_animation_clock(&mut self, target: Duration) -> f32 {
        self.animation_clock.tick_to(target)
    }

    /// The part of `elapsed` that belongs to this step. While the springs
    /// were at rest the clock ran on, and motion that starts now would skip
    /// ahead by that time, so its first step is one refresh at most.
    pub fn motion_step(&self, elapsed: f32) -> f32 {
        if self.springs_in_motion {
            elapsed
        } else {
            elapsed.min(mode::output_refresh_interval(&self.output).as_secs_f32())
        }
    }

    pub fn note_motion(&mut self, in_motion: bool) {
        self.springs_in_motion = in_motion;
    }

    pub fn is_switching(&self) -> bool {
        self.switch.is_active()
    }

    pub fn is_swiping(&self) -> bool {
        self.switch.is_dragging()
    }

    pub(super) fn begin_switch_gesture(&mut self) {
        self.switch.begin();
    }

    /// `travelled` is the fingers' cumulative horizontal travel in pages,
    /// positive rightward. Pulling hard past either end makes a workspace
    /// there; the returned edge is where.
    pub(super) fn update_switch_gesture(&mut self, travelled: f64) -> Option<Edge> {
        let last = self.workspaces.len().saturating_sub(1);
        let torn = self
            .switch
            .drag_to(travelled, last, self.can_add_workspace());
        self.grow_at(torn);
        torn
    }

    /// Follows a swipe another monitor leads, tearing where it tore.
    pub(super) fn follow_switch_gesture(&mut self, travelled: f64, torn: Option<Edge>) {
        let last = self.workspaces.len().saturating_sub(1);
        let torn = torn.filter(|_| self.can_add_workspace());
        self.switch.drag_torn(travelled, last, torn);
        self.grow_at(torn);
    }

    fn grow_at(&mut self, edge: Option<Edge>) {
        match edge {
            Some(Edge::Start) => self.prepend_workspace(),
            Some(Edge::End) => {
                self.add_workspace();
            }
            None => {}
        }
    }

    /// Ends the swipe and makes whichever workspace it landed on active, while
    /// the spring — carrying the speed already on screen — covers the rest of
    /// the distance. `velocity` is in pages per second, positive rightward.
    pub(super) fn end_switch_gesture(&mut self, velocity: f64) -> bool {
        let last = self.workspaces.len().saturating_sub(1);
        let target = self.switch.release(velocity, last);
        self.commit(target)
    }

    pub(super) fn follow_switch_release(&mut self, index: usize, velocity: f64) {
        let target = index.min(self.workspaces.len().saturating_sub(1));
        self.switch.release_to(target, velocity);
        self.commit(target);
    }

    pub(super) fn cancel_switch_gesture(&mut self) {
        self.switch.cancel(self.active);
    }

    /// Pushes the current usable and output areas down to every workspace.
    fn push_areas(&mut self) {
        let output_area = Rectangle::from_size(self.config.logical_size());
        let tiled = shrink(self.usable, self.gaps.outer);
        for workspace in &mut self.workspaces {
            workspace.set_area(tiled, output_area);
            workspace.set_gaps(self.gaps);
        }
    }

    /// Returns whether the area moved, so the caller can skip a relayout.
    pub fn set_usable(&mut self, usable: Rectangle<i32, Logical>) -> bool {
        if self.usable == usable {
            return false;
        }
        self.usable = usable;
        self.push_areas();
        true
    }

    pub fn gaps(&self) -> Gaps {
        self.gaps
    }

    pub fn set_gaps(&mut self, gaps: Gaps) {
        if self.gaps != gaps {
            self.gaps = gaps;
            self.push_areas();
        }
    }

    pub fn set_mode(&mut self, mode: Mode) -> bool {
        if self.config.mode == mode {
            return false;
        }
        self.config.mode = mode;
        self.output
            .change_current_state(Some(mode), None, None, None);
        // A mode change resizes the output, so the layer map has to be
        // re-arranged before the usable area means anything again.
        self.usable = Rectangle::from_size(self.config.logical_size());
        self.push_areas();
        true
    }

    /// Makes `mode` the only mode the output has, and its preferred one: a
    /// nested viewport has exactly the size the host window gives it.
    pub fn set_only_mode(&mut self, mode: Mode) -> bool {
        for old in std::mem::replace(&mut self.config.modes, vec![mode]) {
            self.output.delete_mode(old);
        }
        self.output.add_mode(mode);
        self.output.set_preferred(mode);
        self.config.preferred_mode = Some(mode);
        self.set_mode(mode)
    }

    pub fn set_scale(&mut self, scale: f64) -> bool {
        let scale = Scale::Fractional(usable_scale(scale));
        if self.config.scale.fractional_scale() == scale.fractional_scale() {
            return false;
        }
        self.config.scale = scale;
        self.output
            .change_current_state(None, None, Some(scale), None);
        // Scale changes the logical size, so the usable area is stale until the
        // layer map is re-arranged.
        self.usable = Rectangle::from_size(self.config.logical_size());
        self.push_areas();
        true
    }

    pub fn set_transform(&mut self, transform: Transform) -> bool {
        if self.config.transform == transform {
            return false;
        }
        self.config.transform = transform;
        self.output
            .change_current_state(None, Some(transform), None, None);
        self.usable = Rectangle::from_size(self.config.logical_size());
        self.push_areas();
        true
    }

    /// Whether the config pins this output somewhere, rather than letting
    /// `arrange_outputs` pack it.
    pub fn fixed_position(&self) -> Option<smithay::utils::Point<i32, Logical>> {
        self.fixed_position
    }

    /// Applies the per-output half of the config, pinned at `position` or
    /// left for `arrange_outputs` to pack when it is `None`.
    ///
    /// An output with no scale of its own gets one guessed from its physical
    /// size, so a docked laptop and its monitor can differ.
    pub fn apply_settings(
        &mut self,
        setting: Option<&OutputSetting>,
        position: Option<smithay::utils::Point<i32, Logical>>,
    ) -> Applied {
        let mut changed = false;

        let scale = self
            .chosen
            .scale_for(setting)
            .unwrap_or_else(|| self.guessed_scale());
        changed |= self.set_scale(scale);

        if let Some(transform) = setting.and_then(|s| s.transform) {
            changed |= self.set_transform(transform_from_config(transform));
        }

        let mut new_mode = None;
        if let Some(text) = setting.and_then(|s| s.mode.as_deref()) {
            match mode::parse(text) {
                Some(request) => match mode::resolve(request, &self.config.modes)
                    .and_then(|index| self.config.modes.get(index).copied())
                {
                    Some(mode) if self.set_mode(mode) => new_mode = Some(mode),
                    Some(_) => {}
                    None => {
                        tracing::warn!(output = %self.config.name, ?request, "output has no such mode");
                    }
                },
                None => {
                    tracing::warn!(output = %self.config.name, mode = text, "unparsable mode");
                }
            }
        }

        let position = self.chosen.position_for(setting, position);
        if self.fixed_position != position {
            self.fixed_position = position;
            changed = true;
        }

        self.config.vrr = setting.and_then(|s| s.vrr).unwrap_or_default();
        self.config.default_mode = setting.and_then(|s| s.layout);
        if let Some(mode) = self.config.default_mode {
            self.default_mode = mode;
        }
        Applied {
            changed: changed || new_mode.is_some(),
            mode: new_mode,
        }
    }

    /// Places the output and remembers that it was placed deliberately.
    ///
    /// `set_position` alone is undone by the next `arrange_outputs`, which
    /// re-packs everything that is not pinned; this is what a user dragging a
    /// monitor in the settings panel means.
    pub fn pin_position(&mut self, position: smithay::utils::Point<i32, Logical>) -> bool {
        self.fixed_position = Some(position);
        self.set_position(position)
    }

    /// Sets the scale output management asked for.
    pub fn choose_scale(&mut self, scale: f64) -> bool {
        self.chosen.scale = Some(scale);
        self.set_scale(scale)
    }

    /// Pins the position output management asked for.
    pub fn choose_position(&mut self, position: smithay::utils::Point<i32, Logical>) -> bool {
        self.chosen.position = Some(position);
        self.pin_position(position)
    }

    /// The scale this output should use when nothing configures it.
    pub fn guessed_scale(&self) -> f64 {
        crate::utils::scale::guess_monitor_scale(
            self.output.physical_properties().size,
            self.config.mode.size,
        )
    }

    pub fn set_position(&mut self, position: smithay::utils::Point<i32, Logical>) -> bool {
        if self.config.position == position {
            return false;
        }
        self.config.position = position;
        self.output
            .change_current_state(None, None, None, Some(position));
        true
    }

    #[cfg(test)]
    pub fn default_mode(&self) -> WorkspaceMode {
        self.default_mode
    }

    /// Follows the compositor-wide default unless this output pins its own.
    pub fn set_default_mode(&mut self, mode: WorkspaceMode) {
        self.default_mode = self.config.default_mode.unwrap_or(mode);
    }

    /// Restores the workspace-list invariants. Every mutation ends here.
    pub fn normalize(&mut self) {
        if self.workspaces.is_empty() {
            self.add_workspace();
        }
        let last = self.workspaces.len() - 1;
        self.active = self.active.min(last);
        self.previous = self.previous.min(last);
    }

    /// Never creates and never wraps: `Super+8` on a three-workspace monitor
    /// names nothing, while "next" from the last workspace stays put.
    pub fn resolve(&self, target: WorkspaceRef) -> Option<usize> {
        let last = self.workspaces.len().checked_sub(1)?;
        match target {
            WorkspaceRef::Index(index) => (index <= last).then_some(index),
            WorkspaceRef::Relative(delta) => {
                Some((self.active as i64 + delta as i64).clamp(0, last as i64) as usize)
            }
            WorkspaceRef::Previous => Some(self.previous.min(last)),
        }
    }

    pub(super) fn activate(&mut self, index: usize) -> bool {
        let index = index.min(self.workspaces.len().saturating_sub(1));
        self.switch.animate_to(index);
        self.commit(index)
    }

    /// Shows the workspace at `index` at once, with no slide.
    pub(super) fn jump_to(&mut self, index: usize) -> bool {
        let index = index.min(self.workspaces.len().saturating_sub(1));
        self.switch.snap_to(index);
        self.commit(index)
    }

    /// Moves the model onto `index`, leaving the viewport alone — the caller
    /// has already aimed it, and a swipe's whole point is that its release
    /// velocity survives this step.
    fn commit(&mut self, index: usize) -> bool {
        let index = index.min(self.workspaces.len().saturating_sub(1));
        let changed = index != self.active;
        if changed {
            self.previous = self.active;
            self.active = index;
        }
        self.normalize();
        changed
    }

    pub fn previous_index(&self) -> usize {
        self.previous
    }

    /// Shows the workspace at `active`, sliding there, and remembers
    /// `previous` as where the user came from. Does nothing when both already
    /// hold, so it can run on every refresh without disturbing a swipe.
    pub(super) fn align_to(&mut self, active: usize, previous: usize) {
        if self.active != active {
            self.activate(active);
        }
        self.previous = previous.min(self.workspaces.len().saturating_sub(1));
    }
}

pub fn shrink(rect: Rectangle<i32, Logical>, by: i32) -> Rectangle<i32, Logical> {
    if by <= 0 {
        return rect;
    }
    // Never collapse to nothing, or a large outer gap on a small output would
    // leave no area to lay anything out in.
    let width = (rect.size.w - by * 2).max(1);
    let height = (rect.size.h - by * 2).max(1);
    Rectangle::new(
        (rect.loc.x + by, rect.loc.y + by).into(),
        (width, height).into(),
    )
}

/// Builds the smithay `Output` a descriptor describes.
pub fn output_from_descriptor(descriptor: &OutputDescriptor) -> Output {
    let output = Output::new(
        descriptor.name.clone(),
        PhysicalProperties {
            size: descriptor.physical.size,
            subpixel: descriptor.physical.subpixel,
            make: descriptor.physical.make.clone(),
            model: descriptor.physical.model.clone(),
            serial_number: descriptor.physical.serial_number.clone(),
        },
    );

    output.change_current_state(
        Some(descriptor.current),
        Some(descriptor.native_transform),
        None,
        Some((0, 0).into()),
    );
    if let Some(preferred) = descriptor.preferred {
        output.set_preferred(preferred);
    }
    for mode in &descriptor.modes {
        output.add_mode(*mode);
    }
    output
}

/// A `Copy` handle for an `Output`, cached in its user data.
///
/// `Output` is `Hash + Eq` but not `Copy`, and threading `&Output` through the
/// model would poison every signature.
pub fn output_id(output: &Output) -> OutputId {
    output
        .user_data()
        .insert_if_missing_threadsafe(OutputId::next);
    *output.user_data().get::<OutputId>().expect("just inserted")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nested_resize_leaves_the_new_size_as_the_only_and_preferred_mode() {
        let mut monitor = monitor(1);
        let resized = Mode {
            size: (640, 480).into(),
            refresh: 60_000,
        };
        assert!(monitor.set_only_mode(resized));
        assert_eq!(monitor.config().modes, vec![resized]);
        assert_eq!(monitor.config().preferred_mode, Some(resized));
        assert_eq!(monitor.config().mode, resized);
        assert_eq!(monitor.output().modes(), vec![resized]);
        assert_eq!(monitor.output().preferred_mode(), Some(resized));
    }

    /// A monitor with `workspaces` empty workspaces; building real `Tile`s
    /// would need live Wayland objects.
    fn monitor(workspaces: usize) -> Monitor {
        let mut monitor = Monitor {
            id: OutputId::next(),
            output: Output::new(
                "test".into(),
                PhysicalProperties {
                    size: (0, 0).into(),
                    subpixel: smithay::output::Subpixel::Unknown,
                    make: "test".into(),
                    model: "test".into(),
                    serial_number: "test".into(),
                },
            ),
            global: None,
            config: OutputConfig {
                name: "test".into(),
                connector: ConnectorId::new("test", "m", "m", None),
                edid_identity: "test".into(),
                mode: Mode {
                    size: (1920, 1080).into(),
                    refresh: 60_000,
                },
                preferred_mode: None,
                modes: Vec::new(),
                scale: Scale::Integer(1),
                transform: Transform::Normal,
                position: (0, 0).into(),
                default_mode: None,
                edid: None,
                vrr: Vrr::OnDemand,
                presence: Presence::Shown,
                kind: OutputKind::Physical,
            },
            workspaces: Vec::new(),
            active: 0,
            previous: 0,
            switch: WorkspaceSwitch::new(0),
            usable: Rectangle::from_size((1920, 1080).into()),
            gaps: Gaps::default(),
            default_mode: WorkspaceMode::Tiling,
            fixed_position: None,
            chosen: ChosenPlacement::default(),
            spacecontrol: SpaceControl::new(),
            window_control: WindowControl::default(),
            color: OutputColor::new(false),
            agent_view: None,
            suja: None,
            control_glow: None,
            control_mark: None,
            agent_tile_count: 0,
            animation_clock: Clock::new(),
            springs_in_motion: false,
        };
        for _ in 0..workspaces {
            monitor.workspaces.push(Workspace::new(
                monitor.id,
                WorkspaceMode::Tiling,
                Gaps::default(),
            ));
        }
        monitor
    }

    #[test]
    fn suja_starts_once_per_show_and_cancels_on_hide() {
        let mut display = monitor(1);
        let owner = SurfaceId::new();
        let other = SurfaceId::new();
        display.show_suja(&owner, false);
        assert!(!display.wave_active());
        display.show_suja(&owner, true);
        display.step_agent_overlays(WAVE_SECONDS * 0.5);
        display.show_suja(&owner, true);
        display.show_suja(&other, false);
        assert_eq!(display.suja_wave(), Some((&owner, 0.5)));
        display.step_agent_overlays(WAVE_SECONDS);
        display.show_suja(&owner, true);
        assert_eq!(display.suja_surface(), Some(&owner));
        assert!(!display.agent_overlays_animate());
        assert!(!display.wave_active());

        display.show_suja(&owner, false);
        display.show_suja(&owner, true);
        assert_eq!(display.suja_wave(), Some((&owner, 0.0)));
        display.show_suja(&owner, false);
        assert!(display.suja_surface().is_none());
        assert!(!display.wave_active());
    }

    #[test]
    fn a_scale_the_protocol_cannot_name_is_snapped_to_one_it_can() {
        let mut monitor = monitor(1);
        assert!(monitor.set_scale(1.31));
        assert_eq!(monitor.config().scale.fractional_scale(), 157.0 / 120.0);
        assert!(!monitor.set_scale(157.0 / 120.0));
    }

    #[test]
    fn an_index_past_the_end_names_nothing() {
        let monitor = monitor(3);
        assert_eq!(monitor.resolve(WorkspaceRef::Index(7)), None);
        assert_eq!(monitor.resolve(WorkspaceRef::Index(1)), Some(1));
    }

    #[test]
    fn relative_movement_does_not_wrap() {
        let mut monitor = monitor(3);
        monitor.active = 2;
        assert_eq!(monitor.resolve(WorkspaceRef::Relative(1)), Some(2));

        monitor.active = 0;
        assert_eq!(monitor.resolve(WorkspaceRef::Relative(-1)), Some(0));
        assert_eq!(monitor.resolve(WorkspaceRef::Relative(1)), Some(1));
    }

    #[test]
    fn previous_returns_where_you_came_from() {
        let mut monitor = monitor(4);
        monitor.previous = 2;
        assert_eq!(monitor.resolve(WorkspaceRef::Previous), Some(2));

        // Clamped, in case the list shrank underneath it.
        monitor.previous = 9;
        assert_eq!(monitor.resolve(WorkspaceRef::Previous), Some(3));
    }

    #[test]
    fn a_padded_workspace_takes_the_mode_linked_to_its_index() {
        let mut monitor = monitor(1);
        let own = monitor.default_mode();
        let linked = own.toggled();
        monitor.pad_to(3, &[linked, linked]);
        assert_eq!(monitor.workspace_modes(), [own, linked, own]);

        monitor.follow_modes(&[linked]);
        assert_eq!(monitor.workspace_modes(), [linked, linked, own]);
    }

    #[test]
    fn empty_workspaces_survive_normalize() {
        let mut monitor = monitor(4);
        monitor.normalize();
        assert_eq!(monitor.workspaces().len(), 4);
        assert_invariants(&monitor);
    }

    #[test]
    fn normalize_never_leaves_a_monitor_without_a_workspace() {
        let mut monitor = monitor(0);
        monitor.normalize();
        assert_eq!(monitor.workspaces().len(), 1);
        assert_invariants(&monitor);
    }

    #[test]
    fn ensuring_a_workspace_grows_only_when_missing() {
        let mut monitor = monitor(2);
        let second = monitor.workspaces()[1].id();
        assert_eq!(monitor.ensure_workspace(1, &[]), second);
        assert_eq!(monitor.workspaces().len(), 2);

        let fifth = monitor.ensure_workspace(4, &[]);
        assert_eq!(monitor.workspaces().len(), 5);
        assert_eq!(monitor.workspaces()[4].id(), fifth);
        assert_eq!(monitor.active_index(), 0);
    }

    #[test]
    fn adding_appends_without_moving_the_viewport() {
        let mut monitor = monitor(2);
        assert_eq!(monitor.add_workspace(), Some(2));
        assert_eq!(monitor.active_index(), 0);
        assert_eq!(monitor.workspaces().len(), 3);
    }

    #[test]
    fn pulling_hard_past_the_first_workspace_puts_a_new_one_first() {
        let mut monitor = monitor(2);
        let ids: Vec<_> = monitor.workspaces().iter().map(Workspace::id).collect();

        monitor.begin_switch_gesture();
        monitor.update_switch_gesture(1.0);
        assert_eq!(monitor.workspaces().len(), 3);
        assert_eq!(monitor.workspaces()[1].id(), ids[0]);
        assert_eq!(
            monitor.active().id(),
            ids[0],
            "nothing changes until release"
        );

        assert!(monitor.end_switch_gesture(0.0));
        assert_eq!(monitor.active_index(), 0);
        assert_eq!(monitor.previous_index(), 1);
        settle(&mut monitor);
        assert_eq!(monitor.switch().position(), 0.0);
    }

    #[test]
    fn pulling_hard_past_the_last_workspace_appends_one() {
        let mut monitor = monitor(2);
        monitor.activate(1);
        settle(&mut monitor);

        monitor.begin_switch_gesture();
        monitor.update_switch_gesture(-1.0);
        monitor.update_switch_gesture(-2.0);
        assert_eq!(monitor.workspaces().len(), 3, "one per swipe");
        assert!(monitor.end_switch_gesture(0.0));
        assert_eq!(monitor.active_index(), 2);
    }

    #[test]
    fn a_monitor_never_has_more_than_the_most_workspaces() {
        let mut monitor = monitor(MAX_WORKSPACES - 1);
        assert!(monitor.can_add_workspace());
        assert_eq!(monitor.add_workspace(), Some(MAX_WORKSPACES - 1));
        assert!(!monitor.can_add_workspace());
        assert_eq!(monitor.add_workspace(), None);
        assert_eq!(monitor.workspaces().len(), MAX_WORKSPACES);
    }

    #[test]
    fn a_full_monitor_grows_no_workspace_at_either_end() {
        let mut monitor = monitor(MAX_WORKSPACES);
        let ids: Vec<_> = monitor.workspaces().iter().map(Workspace::id).collect();
        monitor.grow_at(Some(Edge::Start));
        monitor.grow_at(Some(Edge::End));
        let now: Vec<_> = monitor.workspaces().iter().map(Workspace::id).collect();
        assert_eq!(now, ids);
        assert_eq!(monitor.active_index(), 0, "nothing was renumbered");
    }

    #[test]
    fn a_swipe_past_the_end_of_a_full_monitor_stretches_instead_of_tearing() {
        let mut monitor = monitor(MAX_WORKSPACES);
        monitor.activate(MAX_WORKSPACES - 1);
        settle(&mut monitor);
        monitor.begin_switch_gesture();
        assert_eq!(monitor.update_switch_gesture(-1.0), None);
        assert_eq!(monitor.update_switch_gesture(-3.0), None);
        assert_eq!(monitor.workspaces().len(), MAX_WORKSPACES);
        assert!(
            !monitor.end_switch_gesture(0.0),
            "the swipe springs back to the last workspace"
        );
        assert_eq!(monitor.active_index(), MAX_WORKSPACES - 1);

        monitor.activate(0);
        settle(&mut monitor);
        monitor.begin_switch_gesture();
        assert_eq!(monitor.update_switch_gesture(1.0), None);
        assert_eq!(monitor.update_switch_gesture(3.0), None);
        assert_eq!(monitor.workspaces().len(), MAX_WORKSPACES);
    }

    #[test]
    fn a_follower_ignores_a_tear_it_has_no_room_for() {
        let mut monitor = monitor(MAX_WORKSPACES);
        monitor.begin_switch_gesture();
        monitor.follow_switch_gesture(3.0, Some(Edge::Start));
        assert_eq!(monitor.workspaces().len(), MAX_WORKSPACES);
    }

    #[test]
    fn asking_for_a_workspace_past_the_most_gives_the_last_one() {
        let mut monitor = monitor(2);
        let last = monitor.ensure_workspace(MAX_WORKSPACES + 20, &[]);
        assert_eq!(monitor.workspaces().len(), MAX_WORKSPACES);
        assert_eq!(monitor.workspaces()[MAX_WORKSPACES - 1].id(), last);
        monitor.pad_to(MAX_WORKSPACES * 2, &[]);
        assert_eq!(monitor.workspaces().len(), MAX_WORKSPACES);
    }

    #[test]
    fn removing_an_earlier_workspace_keeps_the_active_one_on_screen() {
        let mut monitor = monitor(3);
        monitor.activate(2);
        settle(&mut monitor);
        let active = monitor.active().id();
        let first = monitor.workspaces()[0].id();

        assert!(monitor.take_workspace(first).is_some());
        assert_eq!(monitor.active().id(), active);
        assert_eq!(monitor.switch().position(), 1.0);
    }

    #[test]
    fn moving_a_workspace_keeps_the_one_on_screen_on_screen() {
        let mut monitor = monitor(4);
        monitor.activate(1);
        settle(&mut monitor);
        let ids: Vec<_> = monitor.workspaces().iter().map(Workspace::id).collect();

        assert!(monitor.move_workspace(0, 3));
        let moved: Vec<_> = monitor.workspaces().iter().map(Workspace::id).collect();
        assert_eq!(moved, [ids[1], ids[2], ids[3], ids[0]]);
        assert_eq!(monitor.active().id(), ids[1]);
        assert_eq!(monitor.switch().position(), 0.0);
        assert!(!monitor.move_workspace(2, 2));
        assert!(!monitor.move_workspace(9, 0));
    }

    /// The rules `Shell::assert_invariants` enforces, for one monitor.
    fn assert_invariants(monitor: &Monitor) {
        assert!(!monitor.workspaces().is_empty());
        assert!(monitor.active_index() < monitor.workspaces().len());
        assert!(monitor.previous_index() < monitor.workspaces().len());
    }

    #[test]
    fn normalize_is_idempotent() {
        let mut monitor = monitor(4);
        monitor.normalize();
        let after_once = monitor.workspaces().len();
        monitor.normalize();
        assert_eq!(monitor.workspaces().len(), after_once);
        assert_invariants(&monitor);
    }

    /// Runs the viewport spring at 60 Hz until it lands, then snaps it onto the
    /// target — the same two-step the render loop performs every frame.
    fn settle(monitor: &mut Monitor) {
        for _ in 0..600 {
            if !monitor.is_switching() {
                monitor.switch_mut().settle();
                return;
            }
            monitor.switch_mut().step(1.0 / 60.0);
        }
        panic!("the viewport never came to rest");
    }

    #[test]
    fn switching_away_keeps_the_empty_workspace_you_left() {
        let mut monitor = monitor(3);
        monitor.activate(1);
        settle(&mut monitor);
        monitor.normalize();

        assert_eq!(monitor.workspaces().len(), 3);
        assert_eq!(monitor.active_index(), 1);
        assert_eq!(monitor.switch().position(), 1.0);
        assert_invariants(&monitor);
    }

    #[test]
    fn activating_slides_the_viewport_rather_than_teleporting_it() {
        let mut monitor = monitor(4);
        monitor.activate(2);

        assert_eq!(monitor.active_index(), 2, "the model commits immediately");
        assert!(monitor.switch().position() < 2.0, "the pixels catch up");
        assert!(monitor.is_switching());

        settle(&mut monitor);
        assert_eq!(monitor.switch().position(), monitor.active_index() as f64);
    }

    #[test]
    fn a_swipe_commits_the_workspace_it_lands_on() {
        let mut monitor = monitor(4);

        monitor.begin_switch_gesture();
        assert!(monitor.is_swiping());
        // Two thirds of the way to the next workspace, then let go still moving
        // at about a page a second.
        monitor.update_switch_gesture(-0.66);
        let changed = monitor.end_switch_gesture(-1.0);

        assert!(changed);
        assert_eq!(monitor.active_index(), 1);
        assert!(!monitor.is_swiping());
        settle(&mut monitor);
        assert_eq!(monitor.switch().position(), 1.0);
    }

    #[test]
    fn an_abandoned_swipe_leaves_the_active_workspace_alone() {
        let mut monitor = monitor(4);
        monitor.activate(2);
        settle(&mut monitor);

        monitor.begin_switch_gesture();
        monitor.update_switch_gesture(-0.2);
        // A frame or two of following, as the render loop would deliver.
        for _ in 0..3 {
            monitor.switch_mut().step(1.0 / 60.0);
        }
        assert!(!monitor.end_switch_gesture(0.0));
        assert_eq!(monitor.active_index(), 2);
    }

    #[test]
    fn a_cancelled_swipe_returns_to_where_it_started() {
        let mut monitor = monitor(4);

        monitor.begin_switch_gesture();
        monitor.update_switch_gesture(-0.9);
        monitor.cancel_switch_gesture();

        settle(&mut monitor);
        assert_eq!(monitor.active_index(), 0);
        assert_eq!(monitor.switch().position(), 0.0);
    }

    #[test]
    fn two_workspaces_are_on_screen_mid_swipe_and_one_at_rest() {
        let mut monitor = monitor(4);
        assert_eq!(monitor.visible_workspaces().count(), 1);

        monitor.begin_switch_gesture();
        monitor.update_switch_gesture(-0.5);
        // The tracking spring eases after the fingers; give it time to get
        // between the two pages.
        for _ in 0..30 {
            monitor.switch_mut().step(1.0 / 60.0);
        }

        let visible: Vec<_> = monitor
            .visible_workspaces()
            .map(|(_, offset)| offset.x)
            .collect();
        assert_eq!(visible.len(), 2);
        // One page leaving to the left, its neighbour arriving from the right.
        assert!(visible.iter().any(|x| *x < 0.0));
        assert!(visible.iter().any(|x| *x > 0.0));
    }

    #[test]
    fn disabled_animations_switch_without_a_single_extra_frame() {
        let mut monitor = monitor(4);
        monitor.set_animation_profile(None);
        monitor.activate(2);

        assert!(!monitor.is_switching(), "nothing left to animate");
        assert_eq!(monitor.switch().position(), monitor.active_index() as f64);
        assert_invariants(&monitor);
    }

    #[test]
    fn a_fresh_monitor_already_holds_the_invariant() {
        let monitor = monitor(1);
        assert_invariants(&monitor);
        assert_eq!(monitor.active_index(), 0);
    }

    #[test]
    fn resolve_survives_a_single_workspace() {
        let monitor = monitor(1);
        for target in [
            WorkspaceRef::Relative(5),
            WorkspaceRef::Relative(-5),
            WorkspaceRef::Previous,
        ] {
            assert_eq!(
                monitor.resolve(target),
                Some(0),
                "{target:?} must stay in range"
            );
        }
        assert_eq!(monitor.resolve(WorkspaceRef::Index(9)), None);
    }
}

pub fn transform_from_config(transform: OutputTransform) -> Transform {
    match transform {
        OutputTransform::Normal => Transform::Normal,
        OutputTransform::R90 => Transform::_90,
        OutputTransform::R180 => Transform::_180,
        OutputTransform::R270 => Transform::_270,
        OutputTransform::Flipped => Transform::Flipped,
        OutputTransform::Flipped90 => Transform::Flipped90,
        OutputTransform::Flipped180 => Transform::Flipped180,
        OutputTransform::Flipped270 => Transform::Flipped270,
    }
}

#[cfg(test)]
mod transform_tests {
    use super::*;

    #[test]
    fn every_config_transform_maps() {
        // A missing arm would silently rotate someone's display wrong.
        for (from, to) in [
            (OutputTransform::Normal, Transform::Normal),
            (OutputTransform::R90, Transform::_90),
            (OutputTransform::R180, Transform::_180),
            (OutputTransform::R270, Transform::_270),
            (OutputTransform::Flipped, Transform::Flipped),
            (OutputTransform::Flipped90, Transform::Flipped90),
            (OutputTransform::Flipped180, Transform::Flipped180),
            (OutputTransform::Flipped270, Transform::Flipped270),
        ] {
            assert_eq!(transform_from_config(from), to);
        }
    }
}
