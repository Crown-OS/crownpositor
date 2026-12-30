//! Output configuration, as the protocol and the config file both see it.
//!
//! Everything that changes an output funnels through here: the
//! `zwlr_output_management_v1` handler, a `compositor.ron` edit, and — once
//! the backend learns to reconfigure itself — hotplug. One funnel is what
//! keeps "the config said X" and "wlr-randr said X" from drifting apart.

use std::time::Duration;

use calloop::timer::{TimeoutAction, Timer};
use config::{Compositor, OutputLayout, OutputSetting, Vrr};
use protocols::output_management::{
    AdaptiveSync, HeadConfig, HeadId, HeadSnapshot, ModeRequest, ModeSnapshot, OutputConfigRequest,
    VrrSupport,
};
use smithay::{
    backend::drm::VrrSupport as DrmVrrSupport,
    output::{Mode, Output},
    reexports::wayland_server::protocol::wl_output::WlOutput,
    utils::{Logical, Point, Rectangle, Transform},
};

use crate::utils::output_setting::{output_entry, output_setting};
use crate::{
    brightness::{Control, Reading, software_share},
    shell::{
        identity::OfflineHead,
        monitor::{Monitor, OutputConfig, logical_size, transform_from_config, usable_scale},
        output_kind::NestedPersistence,
    },
    state::{
        State,
        backend::DisabledHead,
        output_layouts::{OutputNames, configured_position},
    },
    utils::{
        mode::{self, RequestedMode},
        scale::guess_monitor_scale,
    },
};

/// Scales outside this are refused rather than clamped: a client that asked
/// for something impossible should be told, not quietly given something else.
const SCALE_RANGE: std::ops::RangeInclusive<f64> = 0.1..=8.0;

/// How long to wait before writing an applied configuration to disk.
///
/// A settings panel dragging a scale slider tests and applies on every frame;
/// without this the config file would be rewritten at input rate.
const PERSIST_DEBOUNCE: Duration = Duration::from_millis(500);

/// Whether a configuration should be carried out or only checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyMode {
    Test,
    Apply,
}

/// One head with every field decided — the client's request merged onto what
/// the head has now, so validation never has to reason about `None`.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedHead {
    pub(crate) id: HeadId,
    pub(crate) enabled: bool,
    mode: Mode,
    position: Point<i32, Logical>,
    transform: Transform,
    scale: f64,
    adaptive_sync: bool,
}

impl ResolvedHead {
    fn geometry(&self) -> Rectangle<i32, Logical> {
        Rectangle::new(
            self.position,
            logical_size(self.mode.size, self.scale, self.transform),
        )
    }
}

/// What a head looks like right now, whether or not it is an output.
///
/// A configuration may enable a head that has no `Monitor`, so resolution
/// cannot read from one.
struct Current {
    mode: Mode,
    modes: Vec<Mode>,
    position: Point<i32, Logical>,
    transform: Transform,
    scale: f64,
    adaptive_sync: bool,
}

impl Current {
    fn from_monitor(config: &OutputConfig, adaptive_sync: bool) -> Self {
        Self {
            mode: config.mode,
            modes: config.modes.clone(),
            position: config.position,
            transform: config.transform,
            scale: config.scale.fractional_scale(),
            adaptive_sync,
        }
    }

    /// The configured values, or the ones a new monitor gets where the config
    /// has none: what a client leaves out must not reset them.
    fn from_disabled(
        head: &DisabledHead,
        setting: Option<&OutputSetting>,
        position: Point<i32, Logical>,
    ) -> Self {
        let mode = setting
            .and_then(|setting| mode::parse(setting.mode.as_deref()?))
            .and_then(|request| mode::resolve(request, &head.modes))
            .or(head.preferred)
            .and_then(|index| head.modes.get(index))
            .or_else(|| head.modes.first())
            .copied()
            .unwrap_or(Mode {
                size: (0, 0).into(),
                refresh: 0,
            });

        Self {
            mode,
            modes: head.modes.clone(),
            position,
            transform: setting
                .and_then(|setting| setting.transform)
                .map_or(Transform::Normal, transform_from_config),
            scale: setting.and_then(|setting| setting.scale).map_or_else(
                || guess_monitor_scale(head.physical_mm.into(), mode.size),
                usable_scale,
            ),
            adaptive_sync: false,
        }
    }
}

/// Why a configuration was refused. Logged, and turned into `failed` on the
/// wire — the protocol has no way to say which head was the problem.
#[derive(Debug, PartialEq)]
enum Rejection {
    NoHeads,
    AllDisabled,
    UnknownHead(String),
    NoSuchMode(String),
    ScaleOutOfRange(String, f64),
    Overlap(String, String),
    /// Needs hardware work the backend cannot do yet.
    Unsupported(String),
    /// More heads would be on than the GPUs have CRTCs to drive.
    NotEnoughCrtcs,
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoHeads => write!(f, "the configuration is empty"),
            Self::AllDisabled => write!(f, "it would disable every output"),
            Self::UnknownHead(head) => write!(f, "head {head} is not connected"),
            Self::NoSuchMode(head) => write!(f, "head {head} has no such mode"),
            Self::ScaleOutOfRange(head, scale) => {
                write!(f, "scale {scale} on head {head} is outside {SCALE_RANGE:?}")
            }
            Self::Overlap(left, right) => write!(f, "heads {left} and {right} would overlap"),
            Self::Unsupported(what) => write!(f, "{what} is not supported yet"),
            Self::NotEnoughCrtcs => write!(f, "the GPUs cannot drive every enabled head at once"),
        }
    }
}

impl State {
    /// The head list as the protocol should see it right now.
    ///
    /// Sorted by id so the diff in `set_heads` is stable — an unsorted list
    /// would make an unrelated hotplug reorder every head and look like a
    /// change to every client.
    pub fn output_head_snapshots(&self) -> Vec<HeadSnapshot> {
        let mut heads: Vec<HeadSnapshot> = self
            .shell
            .shown_monitors()
            .map(|monitor| {
                let output = monitor.output();
                let adaptive_sync = if self.backend.vrr_enabled(output) {
                    AdaptiveSync::Enabled
                } else {
                    AdaptiveSync::Disabled
                };
                head_snapshot(
                    monitor,
                    adaptive_sync,
                    vrr_support(self.backend.vrr_support(output)),
                )
            })
            .chain(self.backend.disabled_heads().iter().map(disabled_snapshot))
            .collect();
        heads.sort_by(|left, right| left.id.as_str().cmp(right.id.as_str()));
        heads
    }

    /// The smithay `Output` a client's `wl_output` refers to.
    ///
    /// `None` for an output unplugged since the client bound it, which is a
    /// race rather than a misbehaving client.
    pub fn output_for(&self, wl_output: &WlOutput) -> Option<Output> {
        Output::from_resource(wl_output).filter(|output| self.shell.contains_output(output))
    }

    /// Everything that has to follow an output change: the head list clients
    /// see, and the gamma ramps the hardware holds.
    ///
    /// The protocol half sends only what actually changed. The gamma half is
    /// here rather than at each call site because a modeset clears the CRTC's
    /// lookup table, so an output that has just been reconfigured has lost
    /// whatever night light put there, and every ramp is written again.
    pub fn refresh_output_heads(&mut self) {
        self.sync_offline_heads();
        let heads = self.output_head_snapshots();
        self.wayland
            .output_management_state
            .set_heads::<State>(heads);
        self.display_gamma.forget_all();
        self.apply_output_color();
    }

    /// The one door for changing outputs: the protocol, a config reload and
    /// hotplug all arrive here.
    ///
    /// Returns whether the configuration is (or would be) accepted. `Test`
    /// must leave everything exactly as it found it.
    pub fn reconfigure_outputs(&mut self, request: OutputConfigRequest, mode: ApplyMode) -> bool {
        let heads = match self.resolve(&request) {
            Ok(heads) => heads,
            Err(rejection) => {
                tracing::info!(%rejection, "output configuration refused");
                return false;
            }
        };

        if let Err(rejection) = validate(&heads) {
            tracing::info!(%rejection, "output configuration refused");
            return false;
        }

        if let Err(rejection) = self.validate_against_hardware(&heads) {
            tracing::info!(%rejection, "output configuration refused");
            return false;
        }

        if mode == ApplyMode::Test {
            return true;
        }

        self.apply_resolved(&heads);
        self.schedule_persist();
        true
    }

    /// Queues a write-back of the current output state to `compositor.ron`.
    ///
    /// Only ever called after a *successful apply* or a software brightness
    /// the user set — never on a test, and never on a hotplug that changed no
    /// setting — because the user may have the file open in an editor and the
    /// compositor would win.
    ///
    /// Only the file waits. The config in memory is applied again whenever an
    /// output comes or goes, so it takes the change now.
    pub(crate) fn schedule_persist(&mut self) {
        let mut compositor = std::mem::take(&mut self.config.current.compositor);
        self.derive_output_settings(&mut compositor);
        if let Some(layout) = self.current_output_layout() {
            replace_layout(&mut compositor.output_layouts, layout.clone());
            replace_layout(&mut self.config.pending_layouts, layout);
        }
        self.config.current.compositor = compositor;

        if let Some(token) = self.config.persist.take() {
            self.common.event_loop_handle.remove(token);
        }

        let token = self
            .common
            .event_loop_handle
            .insert_source(Timer::from_duration(PERSIST_DEBOUNCE), |_, _, state| {
                state.config.persist = None;
                state.persist_output_config();
                TimeoutAction::Drop
            })
            .ok();

        self.config.persist = token;
    }

    /// Writes a change that still waits for its [`PERSIST_DEBOUNCE`]. Runs before
    /// an output goes, because the write reads the settings from the outputs that
    /// are lit, and before the session ends.
    pub(crate) fn persist_pending_output_config(&mut self) {
        if let Some(token) = self.config.persist.take() {
            self.common.event_loop_handle.remove(token);
            self.persist_output_config();
        }
    }

    /// Writes the outputs section back, preserving everything else in the file.
    ///
    /// Read-modify-write rather than serialising the in-memory `Compositor`:
    /// the live config is only partially refreshed by the watcher — a window
    /// rule edit updates the *compiled* rules and not
    /// `compositor.window_rules`, and `startup` is never updated at all — so
    /// writing from memory would silently discard hand-edited sections.
    fn persist_output_config(&mut self) {
        let saved = config::edit_section(Compositor::SECTION, |on_disk: &mut Compositor| {
            self.derive_output_settings(on_disk);
            for layout in &self.config.pending_layouts {
                replace_layout(&mut on_disk.output_layouts, layout.clone());
            }
        });

        match saved {
            Ok(on_disk) => {
                self.config.pending_layouts.clear();
                // The watcher suppresses the echo of our own write by content
                // hash, so this will not come back as a config change; keeping
                // the in-memory copy in step is what stops the next write from
                // re-diverging.
                self.config.current.compositor = on_disk;
                tracing::debug!("persisted the output configuration");
            }
            Err(err) => tracing::warn!(%err, "failed to persist the output configuration"),
        }
    }

    /// Per-monitor settings, merged onto whatever the file already had.
    ///
    /// Each monitor edits the entry `Compositor::output` reads for it, the one
    /// named by its connector first, so hand-written config keeps its shape.
    fn derive_output_settings(&self, on_disk: &mut Compositor) {
        let nested = NestedPersistence::from_environment();

        // A monitor switched off has to be recorded, or it comes back on at
        // the next start and the user has to switch it off again every boot.
        // A panel switched off by the closed lid is not the user's choice.
        for head in self.switched_off_by_user(nested) {
            output_entry(on_disk, &head.connector, &head.identity).enabled = Some(false);
        }

        for monitor in self.shell.persisted_monitors(nested) {
            let config = monitor.config();
            let entry = output_entry(on_disk, &config.name, config.connector.as_str());

            // Explicitly on, so a monitor switched back on stops being
            // suppressed by a stale `enabled: false`.
            entry.enabled = Some(true);
            entry.scale = Some(config.scale.fractional_scale());
            entry.transform = Some(transform_to_config(config.transform));
            entry.mode = Some(mode::format(config.mode));
            // Position lives in the per-set layout; the flat entry keeps it
            // only as the fallback for a monitor set that has none.
            entry
                .position
                .get_or_insert((config.position.x, config.position.y));
            record_software_brightness(entry, self.brightness.reading(monitor.id()));
        }
    }

    /// The arrangement for exactly the monitors that are plugged in now, lit
    /// or switched off.
    ///
    /// Left alone while the closed lid keeps the panel off: the monitors
    /// are placed for the lid, not the way the user arranged them.
    fn current_output_layout(&self) -> Option<OutputLayout> {
        let nested = NestedPersistence::from_environment();
        let present = self.output_set();
        if present.is_empty() || !self.clamshell.suppressed().is_empty() {
            return None;
        }

        Some(OutputLayout {
            positions: self
                .shell
                .persisted_monitors(nested)
                .map(|monitor| {
                    let config = monitor.config();
                    (
                        config.connector.as_str().to_owned(),
                        config.position.x,
                        config.position.y,
                    )
                })
                .collect(),
            disabled: self
                .switched_off_by_user(nested)
                .map(|head| head.identity.clone())
                .collect(),
            heads: present,
        })
    }

    /// The persisted heads that are off, less the panel the closed lid
    /// switched off.
    fn switched_off_by_user(
        &self,
        nested: NestedPersistence,
    ) -> impl Iterator<Item = &OfflineHead> {
        let suppressed = self.clamshell.suppressed();
        self.shell.offline_heads().iter().filter(move |head| {
            head.kind.is_persisted(nested) && !suppressed.contains(&head.connector)
        })
    }

    /// Turns one head on or off, if it is not already.
    fn set_head_enabled(&mut self, head: &ResolvedHead, enabled: bool) {
        let already = self.shell.monitor_by_name(head.id.as_str()).is_some();
        if already == enabled {
            return;
        }

        match crate::state::backend::BackendState::set_head_enabled(self, head.id.as_str(), enabled)
        {
            Ok(true) => {}
            // The head vanished between validation and here — a hotplug race,
            // not a failure worth undoing the rest of the configuration for.
            Ok(false) => tracing::debug!(head = %head.id, "head disappeared while applying"),
            Err(err) => {
                tracing::error!(%err, head = %head.id, enabled, "failed to switch a monitor")
            }
        }
    }

    /// The half of validation only the backend can answer.
    ///
    /// Kept separate from [`validate`] so the geometry rules stay unit-testable
    /// without a GPU, and so a nested session refuses exactly the things it
    /// genuinely cannot do rather than pretending.
    fn validate_against_hardware(&self, heads: &[ResolvedHead]) -> Result<(), Rejection> {
        if !self.backend.can_light(heads) {
            return Err(Rejection::NotEnoughCrtcs);
        }
        for head in heads.iter().filter(|head| head.enabled) {
            // A head being switched on has no `Output` to ask yet; its mode
            // was already checked against the list the backend advertised.
            let Some(monitor) = self.shell.monitor_by_name(head.id.as_str()) else {
                continue;
            };
            let output = monitor.output();

            if head.mode != monitor.config().mode && !self.backend.supports_mode(output, head.mode)
            {
                return Err(Rejection::NoSuchMode(head.id.to_string()));
            }

            if head.adaptive_sync
                && matches!(
                    self.backend.vrr_support(output),
                    DrmVrrSupport::NotSupported
                )
            {
                return Err(Rejection::Unsupported(format!(
                    "adaptive sync on head {}",
                    head.id
                )));
            }
        }

        Ok(())
    }

    /// Merges a request onto the current state, rejecting anything that names
    /// something the compositor does not have.
    fn resolve(&self, request: &OutputConfigRequest) -> Result<Vec<ResolvedHead>, Rejection> {
        if request.heads.is_empty() {
            return Err(Rejection::NoHeads);
        }

        let disabled = self.backend.disabled_heads();
        let mut placed_by_us = Vec::with_capacity(request.heads.len());

        let mut heads = request
            .heads
            .iter()
            .map(|(id, config)| {
                if let Some(monitor) = self.shell.monitor_by_name(id.as_str()) {
                    placed_by_us.push(false);
                    let vrr = self.backend.vrr_enabled(monitor.output());
                    let current = Current::from_monitor(monitor.config(), vrr);
                    return resolve_head(id, config, &current);
                }
                let head = disabled
                    .iter()
                    .find(|head| head.name == id.as_str())
                    .ok_or_else(|| Rejection::UnknownHead(id.to_string()))?;
                placed_by_us.push(matches!(config, HeadConfig::Enabled { position: None, .. }));
                let names = self.switched_off_names(head);
                let setting = output_setting(&self.config.current, names.connector, names.identity);
                let position = head
                    .position
                    .unwrap_or_else(|| self.switched_off_position(names, setting));
                resolve_head(id, config, &Current::from_disabled(head, setting, position))
            })
            .collect::<Result<Vec<_>, _>>()?;
        clear_of_others(&mut heads, &placed_by_us);
        Ok(heads)
    }

    fn switched_off_names<'a>(&'a self, head: &'a DisabledHead) -> OutputNames<'a> {
        let identity = self
            .shell
            .offline_heads()
            .iter()
            .find(|offline| offline.connector == head.name)
            .map_or(head.identity.as_str(), |offline| offline.identity.as_str());
        OutputNames {
            identity,
            connector: &head.name,
        }
    }

    /// Where a head that has not been lit since the start goes when it is
    /// switched on without a position: where the config pins it, else right
    /// of every lit monitor.
    fn switched_off_position(
        &self,
        names: OutputNames,
        setting: Option<&OutputSetting>,
    ) -> Point<i32, Logical> {
        configured_position(self.matched_output_layout().as_ref(), names, setting).map_or_else(
            || {
                let right = self
                    .shell
                    .shown_monitors()
                    .map(|monitor| monitor.geometry())
                    .map(|geometry| geometry.loc.x + geometry.size.w)
                    .max()
                    .unwrap_or(0);
                Point::from((right, 0))
            },
            Point::from,
        )
    }

    /// Pushes an accepted configuration onto the shell.
    ///
    /// Only the parts that need no hardware reconfiguration; `validate` has
    /// already refused anything else, so there is nothing here that can fail
    /// halfway and leave the desktop inconsistent.
    fn apply_resolved(&mut self, heads: &[ResolvedHead]) {
        // Off before on: a head being switched off frees the CRTC that the one
        // being switched on may need, and doing it the other way round fails
        // on a GPU that is exactly at its limit.
        for head in heads.iter().filter(|head| !head.enabled) {
            self.set_head_enabled(head, false);
        }
        for head in heads.iter().filter(|head| head.enabled) {
            self.set_head_enabled(head, true);
        }

        for head in heads.iter().filter(|head| head.enabled) {
            let Some(monitor) = self.shell.monitor_by_name_mut(head.id.as_str()) else {
                continue;
            };

            // The `Output` first, then the hardware: the KMS backend's
            // `DrmCompositor` takes its render size from the `Output`, so a
            // frame rendered between the two would be committed at the size
            // the swapchain no longer has.
            let output = monitor.output().clone();
            let mode_changed = monitor.set_mode(head.mode);
            monitor.choose_scale(head.scale);
            monitor.set_transform(head.transform);
            monitor.choose_position(head.position);

            if mode_changed && let Err(err) = self.backend.set_output_mode(&output, head.mode) {
                tracing::error!(%err, output = %head.id, "failed to set the mode");
            }
            // Clients echo the current state back with every change, so only a
            // request that differs from it is the user choosing: it overrides
            // the policy until the config is next applied.
            if head.adaptive_sync != self.backend.vrr_enabled(&output)
                && let Some(monitor) = self.shell.monitor_mut(&output)
            {
                monitor.config_mut().vrr = match head.adaptive_sync {
                    true => Vrr::On,
                    false => Vrr::Off,
                };
                self.backend.queue_redraw(Some(&output));
            }
        }

        self.shell.arrange_outputs();

        let outputs: Vec<_> = self
            .shell
            .monitors()
            .iter()
            .map(|monitor| monitor.output().clone())
            .collect();
        for output in outputs {
            self.shell.refresh_usable(&output);
            self.shell.readvertise_output(&output);
        }

        // Idle, not inline: the client is still inside its `apply`, and the
        // `succeeded` event has to reach it before the `done` that a new
        // serial would produce — otherwise its next configuration is
        // cancelled the instant it is created.
        self.common
            .event_loop_handle
            .insert_idle(|state| state.refresh_output_heads());

        self.queue_redraw();
    }
}

/// A disabled output keeps its last position for the next time it is lit.
/// Other monitor sets have independent arrangements.
fn replace_layout(layouts: &mut Vec<OutputLayout>, mut layout: OutputLayout) {
    if let Some(previous) = layouts.iter().find(|old| old.matches(&layout.heads)) {
        for name in &layout.disabled {
            if layout.position_of(name).is_none()
                && let Some((x, y)) = previous.position_of(name)
            {
                layout.positions.push((name.clone(), x, y));
            }
        }
    }
    layouts.retain(|old| !old.matches(&layout.heads));
    layouts.push(layout);
}

/// Keeps a software level in its entry. Backlights and DDC/CI monitors keep
/// their own level, so their entry is left alone.
fn record_software_brightness(entry: &mut OutputSetting, reading: Reading) {
    if reading.control == Control::Software {
        entry.software_brightness = software_share(reading.level);
    }
}

fn resolve_head(
    id: &HeadId,
    config: &HeadConfig,
    current: &Current,
) -> Result<ResolvedHead, Rejection> {
    let HeadConfig::Enabled {
        mode,
        position,
        transform,
        scale,
        adaptive_sync,
    } = config
    else {
        return Ok(ResolvedHead {
            id: id.clone(),
            enabled: false,
            mode: current.mode,
            position: current.position,
            transform: current.transform,
            scale: current.scale,
            adaptive_sync: false,
        });
    };

    let mode = match mode {
        None => current.mode,
        Some(request) => resolve_mode(request, &current.modes)
            .and_then(|index| current.modes.get(index).copied())
            .ok_or_else(|| Rejection::NoSuchMode(id.to_string()))?,
    };

    Ok(ResolvedHead {
        id: id.clone(),
        enabled: true,
        mode,
        position: position.unwrap_or(current.position),
        transform: transform.unwrap_or(current.transform),
        scale: scale.unwrap_or(current.scale),
        adaptive_sync: adaptive_sync.unwrap_or(current.adaptive_sync),
    })
}

/// The advertised mode a protocol request names, by index. A custom mode is
/// honoured only at an advertised size: there is no modeline calculator, and
/// a made-up timing would promise something the panel cannot display.
fn resolve_mode(request: &ModeRequest, modes: &[Mode]) -> Option<usize> {
    match request {
        ModeRequest::Advertised(index) => (*index < modes.len()).then_some(*index),
        ModeRequest::Custom { size, refresh } => mode::resolve(
            RequestedMode {
                size: *size,
                refresh_millihertz: *refresh,
            },
            modes,
        ),
    }
}

/// Everything that can be decided without asking the hardware.
fn validate(heads: &[ResolvedHead]) -> Result<(), Rejection> {
    if heads.iter().all(|head| !head.enabled) {
        return Err(Rejection::AllDisabled);
    }

    for head in heads {
        if !SCALE_RANGE.contains(&head.scale) {
            return Err(Rejection::ScaleOutOfRange(head.id.to_string(), head.scale));
        }
    }

    let enabled: Vec<&ResolvedHead> = heads.iter().filter(|head| head.enabled).collect();
    for (index, head) in enabled.iter().enumerate() {
        for other in &enabled[index + 1..] {
            if head.geometry().intersection(other.geometry()).is_some() {
                return Err(Rejection::Overlap(
                    head.id.to_string(),
                    other.id.to_string(),
                ));
            }
        }
    }

    Ok(())
}

/// Moves each head the compositor placed itself (one switched on without a
/// position) right of the other enabled heads when it would overlap one.
fn clear_of_others(heads: &mut [ResolvedHead], placed_by_us: &[bool]) {
    for index in 0..heads.len() {
        if !placed_by_us.get(index).copied().unwrap_or(false) || !heads[index].enabled {
            continue;
        }
        let geometry = heads[index].geometry();
        let others = heads
            .iter()
            .enumerate()
            .filter(|(other, head)| *other != index && head.enabled)
            .map(|(_, head)| head.geometry());
        if others
            .clone()
            .all(|other| other.intersection(geometry).is_none())
        {
            continue;
        }
        let right = others
            .map(|other| other.loc.x + other.size.w)
            .max()
            .unwrap_or(0);
        heads[index].position = (right, 0).into();
    }
}

fn head_snapshot(
    monitor: &Monitor,
    adaptive_sync: AdaptiveSync,
    vrr_support: VrrSupport,
) -> HeadSnapshot {
    let config = monitor.config();
    let modes = config
        .modes
        .iter()
        .map(|mode| ModeSnapshot {
            size: mode.size,
            refresh: mode.refresh,
            preferred: config
                .preferred_mode
                .is_some_and(|preferred| preferred == *mode),
        })
        .collect::<Vec<_>>();

    HeadSnapshot {
        id: HeadId::new(config.name.as_str()),
        description: description(config),
        // The EDID is the only honest source: smithay's `PhysicalProperties`
        // has no null, so it says "Unknown" where the panel said nothing, and
        // repeating that to clients would be a lie rather than an absence.
        make: config.edid.as_ref().map(|edid| edid.make.clone()),
        model: config.edid.as_ref().map(|edid| edid.model.clone()),
        serial: config.edid.as_ref().and_then(|edid| edid.serial.clone()),
        physical_size_mm: monitor.output().physical_properties().size,
        current_mode: modes
            .iter()
            .position(|mode| mode.size == config.mode.size && mode.refresh == config.mode.refresh),
        modes,
        // A monitor the shell holds is on by definition; a head that is off
        // has no `Monitor` at all. Disabled heads arrive with the backend's
        // head registry.
        enabled: true,
        position: config.position,
        transform: config.transform,
        scale: config.scale.fractional_scale(),
        adaptive_sync,
        vrr_support,
    }
}

/// The protocol's view of a monitor that is plugged in but switched off.
///
/// `position`, `transform` and `scale` are suppressed by the protocol for a
/// disabled head, so their values here are never sent.
fn disabled_snapshot(head: &DisabledHead) -> HeadSnapshot {
    HeadSnapshot {
        id: HeadId::new(head.name.as_str()),
        description: match (&head.make, &head.model) {
            (Some(make), Some(model)) => format!("{make} {model} ({})", head.name),
            _ => head.name.clone(),
        },
        make: head.make.clone(),
        model: head.model.clone(),
        serial: head.serial.clone(),
        physical_size_mm: head.physical_mm.into(),
        modes: head
            .modes
            .iter()
            .enumerate()
            .map(|(index, mode)| ModeSnapshot {
                size: mode.size,
                refresh: mode.refresh,
                preferred: head.preferred == Some(index),
            })
            .collect(),
        current_mode: None,
        enabled: false,
        position: head.position.unwrap_or_default(),
        transform: Transform::Normal,
        scale: 1.0,
        adaptive_sync: AdaptiveSync::Disabled,
        vrr_support: if head.vrr_capable {
            VrrSupport::Supported
        } else {
            VrrSupport::Unsupported
        },
    }
}

/// smithay's spelling of adaptive-sync capability, in the protocol's terms.
fn vrr_support(support: DrmVrrSupport) -> VrrSupport {
    match support {
        DrmVrrSupport::NotSupported => VrrSupport::Unsupported,
        DrmVrrSupport::RequiresModeset => VrrSupport::RequiresModeset,
        DrmVrrSupport::Supported => VrrSupport::Supported,
    }
}

fn transform_to_config(transform: Transform) -> config::OutputTransform {
    use config::OutputTransform as Config;
    match transform {
        Transform::Normal => Config::Normal,
        Transform::_90 => Config::R90,
        Transform::_180 => Config::R180,
        Transform::_270 => Config::R270,
        Transform::Flipped => Config::Flipped,
        Transform::Flipped90 => Config::Flipped90,
        Transform::Flipped180 => Config::Flipped180,
        Transform::Flipped270 => Config::Flipped270,
    }
}

/// `"Dell Inc. U2720Q (DP-1)"`, or just the connector name without an EDID.
///
/// Matches what `Output::new` builds internally, so a client that shows this
/// next to a `wl_output` sees the same string twice rather than two spellings
/// of the same monitor.
fn description(config: &OutputConfig) -> String {
    match &config.edid {
        Some(edid) => format!("{} {} ({})", edid.make, edid.model, config.name),
        None => config.name.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::{
        brightness::{FULL, software_level},
        shell::output_kind::OutputKind,
    };

    #[test]
    fn disabling_an_output_preserves_its_position_across_both_writes() {
        let enabled = OutputLayout {
            heads: vec!["A".into(), "B".into()],
            positions: vec![("A".into(), 0, 0), ("B".into(), 700, 0)],
            disabled: vec![],
        };
        let mut saved = Vec::new();
        replace_layout(&mut saved, enabled.clone());
        let disabled = OutputLayout {
            positions: vec![("A".into(), 0, 0)],
            disabled: vec!["B".into()],
            ..enabled
        };
        replace_layout(&mut saved, disabled);
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].position_of("B"), Some((700, 0)));
    }

    #[test]
    fn a_pending_layout_survives_a_change_of_monitor_set() {
        let mut pending = Vec::new();
        for heads in [vec!["A".into()], vec!["A".into(), "B".into()]] {
            replace_layout(
                &mut pending,
                OutputLayout {
                    heads,
                    positions: vec![("A".into(), 700, 0)],
                    disabled: vec![],
                },
            );
        }
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].position_of("A"), Some((700, 0)));
    }

    fn mode(width: i32, height: i32, refresh: i32) -> Mode {
        Mode {
            size: (width, height).into(),
            refresh,
        }
    }

    fn resolved(request: &ModeRequest) -> Option<Mode> {
        let modes = modes();
        resolve_mode(request, &modes).and_then(|index| modes.get(index).copied())
    }

    fn modes() -> Vec<Mode> {
        vec![
            mode(2560, 1440, 144_000),
            mode(2560, 1440, 60_000),
            mode(1920, 1080, 60_000),
        ]
    }

    fn head(name: &str, position: (i32, i32), size: (i32, i32)) -> ResolvedHead {
        ResolvedHead {
            id: HeadId::new(name),
            enabled: true,
            mode: mode(size.0, size.1, 60_000),
            position: position.into(),
            transform: Transform::Normal,
            scale: 1.0,
            adaptive_sync: false,
        }
    }

    #[test]
    fn an_advertised_mode_resolves_by_index() {
        assert_eq!(
            resolved(&ModeRequest::Advertised(1)),
            Some(mode(2560, 1440, 60_000))
        );
        assert_eq!(resolved(&ModeRequest::Advertised(9)), None);
    }

    #[test]
    fn a_custom_mode_must_name_a_size_the_hardware_advertises() {
        assert_eq!(
            resolved(&ModeRequest::Custom {
                size: (3840, 2160).into(),
                refresh: None,
            }),
            None,
            "a size no mode has cannot be synthesised"
        );
    }

    #[test]
    fn a_custom_mode_without_a_refresh_takes_the_fastest() {
        assert_eq!(
            resolved(&ModeRequest::Custom {
                size: (2560, 1440).into(),
                refresh: None,
            }),
            Some(mode(2560, 1440, 144_000))
        );
    }

    #[test]
    fn a_custom_refresh_snaps_to_the_nearest_within_a_hertz() {
        // Clients round millihertz differently, so 59.9 Hz means 60.
        assert_eq!(
            resolved(&ModeRequest::Custom {
                size: (1920, 1080).into(),
                refresh: Some(59_900),
            }),
            Some(mode(1920, 1080, 60_000))
        );
    }

    #[test]
    fn a_custom_refresh_further_than_a_hertz_is_refused() {
        assert_eq!(
            resolved(&ModeRequest::Custom {
                size: (1920, 1080).into(),
                refresh: Some(75_000),
            }),
            None
        );
    }

    #[test]
    fn a_side_by_side_layout_is_accepted() {
        let heads = [
            head("DP-1", (0, 0), (1920, 1080)),
            head("DP-2", (1920, 0), (2560, 1440)),
        ];
        assert_eq!(validate(&heads), Ok(()));
    }

    #[test]
    fn a_stacked_layout_is_accepted() {
        let heads = [
            head("DP-1", (0, 0), (1920, 1080)),
            head("eDP-1", (0, 1080), (1920, 1080)),
        ];
        assert_eq!(validate(&heads), Ok(()));
    }

    #[test]
    fn overlapping_outputs_are_refused() {
        let heads = [
            head("DP-1", (0, 0), (1920, 1080)),
            head("DP-2", (1900, 0), (1920, 1080)),
        ];
        assert_eq!(
            validate(&heads),
            Err(Rejection::Overlap("DP-1".into(), "DP-2".into()))
        );
    }

    #[test]
    fn scale_changes_the_footprint_that_is_checked_for_overlap() {
        // At 1x these would touch; at 0.5x the first is half as wide, so the
        // gap the second sits in is real.
        let mut heads = [
            head("DP-1", (0, 0), (1920, 1080)),
            head("DP-2", (960, 0), (1920, 1080)),
        ];
        assert!(validate(&heads).is_err());

        heads[0].scale = 2.0;
        assert_eq!(validate(&heads), Ok(()));
    }

    #[test]
    fn a_transform_rotates_the_footprint() {
        // Rotated, the 1920x1080 panel is 1080 wide, so a neighbour at 1080
        // fits where one at 1920 would have been needed.
        let mut heads = [
            head("DP-1", (0, 0), (1920, 1080)),
            head("DP-2", (1080, 0), (1920, 1080)),
        ];
        assert!(validate(&heads).is_err());

        heads[0].transform = Transform::_90;
        assert_eq!(validate(&heads), Ok(()));
    }

    #[test]
    fn disabling_one_of_two_outputs_is_allowed() {
        let mut heads = [
            head("DP-1", (0, 0), (1920, 1080)),
            head("DP-2", (1920, 0), (1920, 1080)),
        ];
        heads[1].enabled = false;
        assert_eq!(validate(&heads), Ok(()));
    }

    #[test]
    fn a_disabled_output_is_not_checked_for_overlap() {
        // Both claim the same rectangle, but only one of them is on.
        let mut heads = [
            head("DP-1", (0, 0), (1920, 1080)),
            head("DP-2", (0, 0), (1920, 1080)),
        ];
        assert!(validate(&heads).is_err());

        heads[1].enabled = false;
        assert_eq!(validate(&heads), Ok(()));
    }

    fn disabled_head(modes: Vec<Mode>, preferred: Option<usize>) -> DisabledHead {
        DisabledHead {
            name: "DP-3".into(),
            identity: "Dell U2720Q ABC".into(),
            make: None,
            model: None,
            serial: None,
            physical_mm: (600, 340),
            modes,
            preferred,
            vrr_capable: false,
            kind: OutputKind::Physical,
            position: None,
        }
    }

    fn switched_on(transform: Option<Transform>, scale: Option<f64>) -> HeadConfig {
        HeadConfig::Enabled {
            mode: None,
            position: None,
            transform,
            scale,
            adaptive_sync: None,
        }
    }

    #[test]
    fn a_disabled_head_resolves_against_its_preferred_mode() {
        let disabled = disabled_head(
            vec![mode(1920, 1080, 60_000), mode(2560, 1440, 144_000)],
            Some(1),
        );

        let current = Current::from_disabled(&disabled, None, (1920, 0).into());
        assert_eq!(current.mode, mode(2560, 1440, 144_000));
        assert_eq!(current.scale, 1.0);
    }

    #[test]
    fn a_disabled_head_is_switched_on_with_its_configured_settings() -> Result<(), Rejection> {
        let disabled = disabled_head(modes(), Some(0));
        let setting = OutputSetting {
            mode: Some("1920x1080@60.000".into()),
            scale: Some(1.5),
            transform: Some(config::OutputTransform::R90),
            ..OutputSetting::default()
        };
        let current = Current::from_disabled(&disabled, Some(&setting), Point::default());
        let resolved = |request| resolve_head(&HeadId::new("DP-3"), &request, &current);

        let unset = resolved(switched_on(None, None))?;
        assert_eq!(unset.mode, mode(1920, 1080, 60_000));
        assert_eq!(unset.scale, 1.5);
        assert_eq!(unset.transform, Transform::_90);

        let asked = resolved(switched_on(Some(Transform::_180), Some(2.0)))?;
        assert_eq!(asked.scale, 2.0, "the client's own scale wins");
        assert_eq!(asked.transform, Transform::_180);
        Ok(())
    }

    #[test]
    fn a_disabled_head_with_no_configured_scale_gets_the_guess_of_a_new_monitor() {
        let disabled = disabled_head(vec![mode(3840, 2160, 60_000)], Some(0));
        let without_scale = OutputSetting::default();
        for setting in [None, Some(&without_scale)] {
            let current = Current::from_disabled(&disabled, setting, Point::default());
            assert_eq!(current.scale, 1.5);
        }
    }

    #[test]
    fn an_impossible_configured_scale_does_not_keep_a_head_off() -> Result<(), Rejection> {
        let disabled = disabled_head(modes(), Some(0));
        let setting = OutputSetting {
            scale: Some(20.0),
            ..OutputSetting::default()
        };
        let current = Current::from_disabled(&disabled, Some(&setting), Point::default());
        let head = resolve_head(&HeadId::new("DP-3"), &switched_on(None, None), &current)?;
        assert_eq!(validate(&[head]), Ok(()));
        Ok(())
    }

    #[test]
    fn a_head_with_no_modes_resolves_to_a_zero_mode_rather_than_panicking() {
        let disabled = disabled_head(Vec::new(), None);
        assert_eq!(
            Current::from_disabled(&disabled, None, Point::default())
                .mode
                .refresh,
            0
        );
    }

    #[test]
    fn an_existing_entry_is_updated_rather_than_duplicated() {
        // The user wrote this by hand, keyed on the connector name.
        let mut compositor = Compositor {
            outputs: vec![OutputSetting {
                name: "eDP-1".into(),
                scale: Some(2.0),
                ..OutputSetting::default()
            }],
            ..Compositor::default()
        };

        compositor.output_entry("eDP-1", "Some Panel XYZ").enabled = Some(false);

        let settings = &compositor.outputs;
        assert_eq!(settings.len(), 1, "the hand-written entry must be reused");
        assert_eq!(settings[0].name, "eDP-1", "its spelling must be kept");
        assert_eq!(settings[0].scale, Some(2.0), "unrelated fields survive");
        assert_eq!(settings[0].enabled, Some(false));
    }

    #[test]
    fn a_software_level_is_saved_with_its_monitor_and_found_again() {
        let mut compositor = Compositor::default();
        let dimmed = Reading {
            control: Control::Software,
            level: 4200,
        };
        record_software_brightness(compositor.output_entry("HDMI-A-1", "Acme X 1"), dimmed);
        let saved = |compositor: &Compositor| {
            compositor
                .output("HDMI-A-1", "Acme X 1")
                .and_then(|setting| setting.software_brightness)
        };
        assert_eq!(saved(&compositor), Some(0.42));
        assert_eq!(software_level(saved(&compositor)), 4200);

        let ddc = Reading {
            control: Control::Ddc,
            level: 3000,
        };
        record_software_brightness(compositor.output_entry("HDMI-A-1", "Acme X 1"), ddc);
        assert_eq!(
            saved(&compositor),
            Some(0.42),
            "hardware keeps its own level"
        );

        let full = Reading {
            control: Control::Software,
            level: FULL,
        };
        record_software_brightness(compositor.output_entry("HDMI-A-1", "Acme X 1"), full);
        assert_eq!(saved(&compositor), None, "full brightness forgets the dim");
    }

    #[test]
    fn a_new_entry_is_keyed_on_the_identity() {
        let mut compositor = Compositor::default();
        compositor.output_entry("DP-1", "Dell U2720Q ABC").scale = Some(1.5);

        // Identity, not connector: a replug into another port keeps working.
        assert_eq!(compositor.outputs[0].name, "Dell U2720Q ABC");
    }

    #[test]
    fn the_connector_entry_is_edited_before_an_identity_entry_listed_first() {
        let named = |name: &str| OutputSetting {
            name: name.into(),
            ..OutputSetting::default()
        };
        let mut compositor = Compositor {
            outputs: vec![named("Dell U2720Q ABC"), named("DP-1")],
            ..Compositor::default()
        };
        compositor.output_entry("DP-1", "Dell U2720Q ABC").enabled = Some(true);

        assert_eq!(compositor.outputs.len(), 2);
        assert_eq!(compositor.outputs[0].enabled, None);
        assert_eq!(compositor.outputs[1].enabled, Some(true));
        assert_eq!(
            compositor.output("DP-1", "Dell U2720Q ABC"),
            Some(&compositor.outputs[1])
        );
    }

    #[test]
    fn a_head_switched_on_without_a_position_is_moved_clear_of_the_others() {
        let mut heads = [
            head("DP-1", (0, 0), (1920, 1080)),
            head("DP-2", (1920, 0), (1280, 720)),
            head("DP-3", (1920, 0), (1920, 1080)),
        ];
        clear_of_others(&mut heads, &[false, false, true]);
        assert_eq!(heads[2].position, (3200, 0).into());
        assert_eq!(validate(&heads), Ok(()));
    }

    #[test]
    fn a_head_the_client_placed_is_left_to_validation() {
        let mut heads = [
            head("DP-1", (0, 0), (1920, 1080)),
            head("DP-2", (0, 0), (1920, 1080)),
        ];
        clear_of_others(&mut heads, &[false, false]);
        assert!(validate(&heads).is_err());
    }

    #[test]
    fn turning_everything_off_is_refused() {
        let mut heads = [head("DP-1", (0, 0), (1920, 1080))];
        heads[0].enabled = false;
        assert_eq!(validate(&heads), Err(Rejection::AllDisabled));
    }

    #[test]
    fn a_scale_outside_the_supported_range_is_refused() {
        let mut heads = [head("DP-1", (0, 0), (1920, 1080))];
        heads[0].scale = 12.0;
        assert_eq!(
            validate(&heads),
            Err(Rejection::ScaleOutOfRange("DP-1".into(), 12.0))
        );
    }
}
