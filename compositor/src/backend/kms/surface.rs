//! One connected monitor: its CRTC, swapchain, frame pacing and render pass.
//!
//! The [`DrmCompositor`] does the heavy lifting per frame: damage-tracked
//! rendering into a swapchain buffer, direct scanout onto planes when an
//! element's buffer qualifies, and the atomic commit. This module decides
//! *when* it runs — the [`RedrawState`] machine below — and what it draws,
//! which is the same generic element list the winit backend builds.
//!
//! The state machine (niri's model):
//!
//! ```text
//!            queue_redraw()          render: damage            vblank
//!  Idle ─────────────────────▶ Queued ────────────▶ WaitingForVBlank ──▶ Idle
//!                                │                        ▲    │
//!                                │ render: no damage      │    │ queue_redraw()
//!                                ▼                        │    ▼
//!                WaitingForEstimatedVBlank ───────────────┘  redraw_needed = true
//!                     (calloop timer)
//! ```
//!
//! A frame is queued to KMS only when something actually changed; when nothing
//! did, a timer standing in for the missing vblank keeps animation ticks and
//! frame callbacks flowing without submitting identical buffers. Idle outputs
//! park in `Idle` and cost nothing.

use crownpositor_gpu::{
    registry::RendererKey,
    route::{Route, RoutePolicy, compatible},
};
use std::time::Duration;

use anyhow::Context as _;
use config::Vrr;
use crownpositor_renderer::frame::{FrameRequest, RenderPlan, SceneSnapshot};
use protocols::tearing_control::wants_async_presentation;
use smithay::{
    backend::drm::{
        DrmDeviceFd, DrmEventMetadata, DrmEventTime, DrmNode, VrrSupport,
        compositor::{DrmCompositor, FrameFlags, PrimaryPlaneElement},
    },
    backend::renderer::{
        ImportDma,
        damage::OutputDamageTracker,
        element::{Element, Id, RenderElement, UnderlyingStorage},
    },
    desktop::utils::OutputPresentationFeedback,
    output::{Output, PhysicalProperties},
    reexports::{
        calloop::{
            self, RegistrationToken,
            timer::{TimeoutAction, Timer},
        },
        drm::control::{Mode as DrmMode, connector, crtc},
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback,
    },
    utils::{Physical, Rectangle, Scale, Transform},
    wayland::presentation::Refresh,
};

use crate::rendering::{corners::CornerMemory, warp::WarpCanvases};
use crate::utils::edid::EdidInfo;
use crate::utils::output_setting::output_setting;
use crate::{
    backend::{
        frame_clock::FrameClock,
        kms::{
            KmsState,
            deep_color::{color_formats, wants_deep_color, wants_hdr},
            estimated_vblank::{UNKNOWN_REFRESH_INTERVAL, estimated_vblank_delay},
            feedback::SurfaceFeedback,
            hdr_signal::{DEFAULT_SDR_REFERENCE, panel_luminance, set_hdr_signal},
            head::HeadState,
            present_watch::{PATIENCE, PresentWatch},
            renderer,
            tearing::{BufferLayout, FlipOutcome, FrameShape, Tearing},
            vrr::VrrGate,
        },
        present::{self, CurrentCycle, RefreshCycle, ReleasedClients},
        render::{CrownAllocator, DmabufExporter},
    },
    color::output::ScanoutDepth,
    rendering::{
        self, FrameStyle,
        blur::{BlurCache, BlurConfig},
        rounded::GlesDecorator,
    },
    shell::{
        gaming,
        monitor::{OutputDescriptor, Presence},
        output_kind::OutputKind,
    },
    state::State,
};

const CLEAR_COLOR: [f32; 4] = [0.1, 0.1, 0.1, 1.0];

/// The per-CRTC compositor: our unified allocator in, dmabuf-backed
/// framebuffers out, presentation feedback carried through as frame user data.
pub type SurfaceCompositor =
    DrmCompositor<CrownAllocator, DmabufExporter, OutputPresentationFeedback, DrmDeviceFd>;

pub use crownpositor_backend::RedrawState;
use crownpositor_backend::{PresentationEvent, RenderOutcome};

/// One monitor the KMS backend is driving.
pub struct Surface {
    pub output: Output,
    pub node: DrmNode,
    pub render_node: DrmNode,
    renderer_key: Option<RendererKey>,
    route: RoutePolicy,
    can_render_locally: bool,
    pub compositor: SurfaceCompositor,
    pub frame_clock: FrameClock,
    pub redraw_state: RedrawState,
    /// Begins with each vblank, real or estimated.
    refresh_cycle: CurrentCycle,
    pub present_watch: PresentWatch,
    /// Every backdrop's blur pyramid on this output, kept across frames.
    pub blur: BlurCache,
    pub corners: CornerMemory,
    pub canvases: WarpCanvases,
    /// What clients shown here are told to allocate. `None` when the feedback
    /// could not be built; they keep the global default then.
    pub feedback: Option<SurfaceFeedback>,
    /// A `wp_commit_timer_v1` commit is waiting for a later frame, so every
    /// vblank has to render until it is due.
    pub commit_timers_waiting: bool,
    retry_frame: bool,
    /// Async page flips for a game that asked to tear. `None` when the driver
    /// cannot do them.
    pub tearing: Option<Tearing>,
    /// What the connector can do about adaptive sync, probed once.
    pub vrr_support: VrrSupport,
    pub vrr_gate: VrrGate,
    /// Whether the formats it was built with put 10-bit ones first.
    pub deep_color: bool,
    /// Whether it scans out BT.2100 PQ.
    pub hdr: bool,
    /// Whether the frame queued to KMS is a locked one, until its vblank.
    pub locked_frame_in_flight: Option<bool>,
    /// Whether the frame on the screen is a locked one.
    pub shows_locked_frame: bool,
    /// Whether the panel is powered.
    ///
    /// A blanked output keeps its `Output`, its workspaces and its windows —
    /// only scanout stops — which is what separates this from disabling the
    /// output altogether.
    pub powered: bool,
}

impl Surface {
    pub fn change_primary(
        &mut self,
        primary: DrmNode,
        registry: &crownpositor_gpu::registry::GpuRegistry,
    ) -> anyhow::Result<()> {
        let sampled = registry
            .formats(primary)
            .context("missing primary formats")?;
        let local = registry
            .formats(self.render_node)
            .context("missing scanout formats")?;
        self.feedback = Some(SurfaceFeedback::new(
            primary,
            sampled.clone(),
            self.render_node,
            local.clone(),
            self.compositor.surface(),
        )?);
        self.can_render_locally = compatible(sampled, local);
        self.route = RoutePolicy::default();
        self.reset_resources(None);
        self.redraw_state = std::mem::take(&mut self.redraw_state).queue();
        Ok(())
    }

    fn reset_resources(&mut self, key: Option<RendererKey>) {
        self.renderer_key = key;
        self.blur = Default::default();
        self.corners = Default::default();
        self.canvases = Default::default();
        self.compositor.reset_buffers();
    }

    fn current_refresh_cycle(&mut self) -> RefreshCycle {
        let interval = self
            .frame_clock
            .refresh_interval()
            .unwrap_or(UNKNOWN_REFRESH_INTERVAL);
        self.refresh_cycle.at(self.frame_clock.now(), interval)
    }

    /// Stops waiting for a page flip whose event can no longer come, because
    /// the CRTC was reset or the driver dropped the flip, and renders again.
    /// A late event for that flip finds a queued frame and leaves it queued.
    pub fn forget_lost_flip(&mut self) {
        if self.redraw_state.awaiting_flip() {
            // reset_buffers alone leaves Smithay waiting for the missing event.
            // Only release scanout buffers once the CRTC has actually stopped.
            if let Err(err) = self.compositor.clear() {
                tracing::warn!(%err, output = self.output.name(), "could not retire pending flip");
                return;
            }
            self.compositor.reset_buffers();
            self.reset_tearing();
            self.redraw_state = RedrawState::Queued;
        }
        self.present_watch.forget();
        self.locked_frame_in_flight = None;
        self.shows_locked_frame = false;
    }

    /// The CRTC was reset or handed away, so nothing an async flip left on
    /// it holds any more.
    pub fn reset_tearing(&mut self) {
        if let Some(tearing) = self.tearing.as_mut() {
            tearing.reset();
        }
    }
}

/// Brings a head up on `crtc`, creating its surface and its `Output`.
///
/// The head must already be in the device's registry — discovering a connector
/// and lighting it are separate steps, because a head the config switches off
/// still has to exist to be switched back on.
pub fn enable_head(
    state: &mut State,
    node: DrmNode,
    connector: connector::Handle,
    crtc: crtc::Handle,
    drm_mode: DrmMode,
) -> anyhow::Result<()> {
    let State {
        backend,
        shell,
        common,
        config,
        ..
    } = state;
    let Some(kms) = backend.kms() else {
        return Ok(());
    };

    let Some(head) = kms
        .devices
        .get(&node)
        .and_then(|device| device.heads.get(&connector))
        .cloned()
    else {
        anyhow::bail!("connector {connector:?} is not a known head on {node}");
    };

    // Renderer formats have to come out of the GPU that will render, before
    // the device map is mutably borrowed below.
    let Some(render_node) = kms.devices.get(&node).map(|device| device.render_node) else {
        anyhow::bail!("connector {} appeared on unknown GPU {node}", head.name);
    };
    let renderer_formats = {
        let mut renderer = kms
            .gpu_manager
            .single_renderer(&render_node)
            .with_context(|| format!("no renderer for GPU {render_node}"))?;
        let gles: &mut smithay::backend::renderer::gles::GlesRenderer = renderer.as_mut();
        gles.egl_context().dmabuf_render_formats().clone()
    };

    let compositing_node = kms.primary_render_node;
    let sampled = kms
        .gpu_manager
        .single_renderer(&compositing_node)
        .map(|renderer| renderer.dmabuf_formats())
        .unwrap_or_default();
    let rendered = kms
        .gpu_manager
        .single_renderer(&render_node)
        .map(|renderer| renderer.dmabuf_formats())
        .unwrap_or_default();

    let api = kms.api;
    let vulkan = kms.vulkan.as_ref();
    let Some(device) = kms.devices.get_mut(&node) else {
        return Ok(());
    };
    let Some(gbm) = device.gbm.clone() else {
        anyhow::bail!("{} has no renderer on {node}", head.name);
    };

    let drm_surface = device
        .drm
        .create_surface(crtc, drm_mode, &[connector])
        .with_context(|| format!("failed to create a DRM surface for {}", head.name))?;

    let mode = smithay::output::Mode::from(drm_mode);
    let refresh_interval = (mode.refresh > 0).then(|| {
        // `refresh` is in millihertz.
        Duration::from_nanos(1_000_000_000_000 / mode.refresh as u64)
    });

    let output = shell.add_output(
        &common.display_handle,
        &config.current,
        OutputDescriptor {
            name: head.name.clone(),
            physical: PhysicalProperties {
                size: (head.physical_mm.0 as i32, head.physical_mm.1 as i32).into(),
                subpixel: head.subpixel,
                // smithay has no null here, so an unidentified panel keeps the
                // "Unknown" placeholder; the protocol layer filters it out
                // rather than telling clients that is the make.
                make: head
                    .edid
                    .as_ref()
                    .map_or("Unknown".into(), |edid| edid.make.clone()),
                model: head
                    .edid
                    .as_ref()
                    .map_or("Unknown".into(), |edid| edid.model.clone()),
                serial_number: head
                    .edid
                    .as_ref()
                    .and_then(|edid| edid.serial.clone())
                    .unwrap_or_else(|| "Unknown".into()),
            },
            modes: head.modes.iter().copied().map(Into::into).collect(),
            preferred: head
                .preferred
                .and_then(|index| head.modes.get(index))
                .map(|mode| smithay::output::Mode::from(*mode)),
            current: mode,
            native_transform: Transform::Normal,
            serial: head.edid.as_ref().and_then(|edid| edid.serial.clone()),
            edid: head.edid.clone(),
            presence: Presence::Shown,
            kind: OutputKind::Physical,
        },
    );

    let setting = output_setting(&config.current, &head.name, head.identity.as_str());
    let hdr = wants_hdr(setting) && head.edid.as_ref().is_some_and(EdidInfo::supports_hdr);
    let deep_color = wants_deep_color(setting) || hdr;
    let allocator = device.create_allocator(&gbm, api, vulkan);
    let compositor = match SurfaceCompositor::new(
        smithay::output::OutputModeSource::Auto(output.downgrade()),
        drm_surface,
        // Default plane set: the compositor filters what scanout may use per
        // frame through `FrameFlags` instead.
        None,
        allocator,
        DmabufExporter::new(gbm.clone(), Some(device.render_node)),
        color_formats(deep_color).iter().copied(),
        renderer_formats,
        device.drm.cursor_size(),
        Some(gbm.clone()),
    ) {
        Ok(compositor) => compositor,
        Err(err) => {
            // The output is already on the desktop, and a monitor that stays
            // dark must not keep it there.
            state.output_removed(&output);
            return Err(anyhow::Error::new(err).context(format!(
                "failed to create the DRM compositor for {}",
                head.name
            )));
        }
    };
    let luminance = hdr.then(|| panel_luminance(head.edid.as_ref()));
    if let Some(monitor) = shell.monitor_mut(&output) {
        let color = monitor.color_mut();
        color.depth = ScanoutDepth::of_format(compositor.format());
        match luminance {
            Some(luminance) => {
                let reference = setting
                    .and_then(|setting| setting.sdr_reference_luminance)
                    .unwrap_or(DEFAULT_SDR_REFERENCE);
                color.set_hdr(
                    f64::from(reference),
                    f64::from(luminance.peak),
                    f64::from(luminance.black),
                );
            }
            None => {
                color.set_sdr();
            }
        }
    }
    set_hdr_signal(&device.drm, connector, luminance);

    let vrr_support = compositor
        .vrr_supported(connector)
        .unwrap_or(VrrSupport::NotSupported);
    let tearing = Tearing::new(compositor.surface(), gbm);
    if tearing.is_none() {
        tracing::info!(
            output = head.name,
            "no atomic async page flips; tearing is unavailable"
        );
    }
    tracing::info!(output = head.name, ?mode, %node, ?vrr_support, "monitor enabled");

    let can_render_locally = compatible(&sampled, &rendered);
    let feedback = SurfaceFeedback::new(
        compositing_node,
        sampled,
        device.render_node,
        rendered,
        compositor.surface(),
    )
    .inspect_err(|err| tracing::warn!(%err, output = head.name, "no per-surface dmabuf feedback"))
    .ok();

    let frame_clock = FrameClock::new(refresh_interval, false);
    let present_watch = PresentWatch::new(frame_clock.now());
    device.surfaces.insert(
        crtc,
        Surface {
            output: output.clone(),
            node,
            render_node: device.render_node,
            renderer_key: None,
            route: RoutePolicy::default(),
            can_render_locally,
            compositor,
            refresh_cycle: CurrentCycle::begin(frame_clock.now()),
            frame_clock,
            // First frame right away.
            redraw_state: RedrawState::Queued,
            present_watch,
            blur: BlurCache::default(),
            corners: CornerMemory::default(),
            canvases: WarpCanvases::default(),
            feedback,
            commit_timers_waiting: false,
            retry_frame: false,
            tearing,
            vrr_support,
            vrr_gate: VrrGate::default(),
            deep_color,
            hdr,
            locked_frame_in_flight: None,
            shows_locked_frame: false,
            powered: true,
        },
    );
    if let Some(head) = device.heads.get_mut(&connector) {
        head.state = HeadState::Enabled { crtc };
    }

    state.output_added(&output);

    Ok(())
}

/// Switches a head off without forgetting it exists.
///
/// The `Output` goes — which migrates its workspaces and closes its layer
/// surfaces — and dropping the `Surface` is what actually frees the hardware:
/// `AtomicDrmSurface`'s `Drop` resets the planes, connector and CRTC in one
/// modeset, and releases the primary-plane claim that `create_surface` took.
/// Nothing else can free the CRTC for another connector to use.
pub fn disable_head(state: &mut State, node: DrmNode, connector: connector::Handle) {
    let Some(crtc) = state
        .backend
        .kms()
        .and_then(|kms| kms.devices.get(&node))
        .and_then(|device| device.heads.get(&connector))
        .and_then(|head| head.state.crtc())
    else {
        return;
    };

    let State { backend, shell, .. } = &mut *state;
    // Disabled first, so the head list sent while the output goes already
    // has this head as switched off rather than missing.
    if let Some(head) = backend
        .kms()
        .and_then(|kms| kms.devices.get_mut(&node))
        .and_then(|device| device.heads.get_mut(&connector))
    {
        head.state = HeadState::Disabled;
        head.last_position = shell
            .monitor_by_name(&head.name)
            .map(|monitor| monitor.config().position);
        tracing::info!(output = head.name, %node, "monitor disabled");
    }

    remove_surface(state, node, crtc);
}

/// Takes down the surface on `crtc`, detaching its output from the shell.
///
/// Shared by disabling a head and unplugging one; the difference is only
/// whether the head stays in the registry afterwards.
fn remove_surface(state: &mut State, node: DrmNode, crtc: crtc::Handle) {
    state.persist_pending_output_config();
    let handle = state.common.event_loop_handle.clone();
    let Some(mut surface) = state
        .backend
        .kms()
        .and_then(|kms| kms.devices.get_mut(&node))
        .and_then(|device| device.surfaces.remove(&crtc))
    else {
        return;
    };

    // A parked estimated-vblank timer would fire into a dead output.
    if let Some(token) = surface.redraw_state.cancel() {
        handle.remove(token);
    }
    if let Some(token) = surface.present_watch.timer {
        handle.remove(token);
    }

    state.output_removed(&surface.output);
    renderer::release_when_idle(state, node);
}

/// Forgets a connector that has been unplugged.
pub fn connector_disconnected(state: &mut State, node: DrmNode, connector: connector::Handle) {
    let head = state
        .backend
        .kms()
        .and_then(|kms| kms.devices.get(&node))
        .and_then(|device| device.heads.get(&connector))
        .cloned();
    let Some(head) = head else {
        return;
    };

    if let Some(crtc) = head.state.crtc() {
        remove_surface(state, node, crtc);
    }

    if let Some(device) = state
        .backend
        .kms()
        .and_then(|kms| kms.devices.get_mut(&node))
    {
        device.heads.remove(&connector);
    }

    tracing::info!(output = head.name, %node, "monitor disconnected");
    state.refresh_output_heads();
}

/// Renders every output whose state machine says "queued". Called once per
/// event-loop dispatch, which is how a `queue_redraw` from *inside* event
/// handling turns into a frame *after* all events have been drained —
/// coalescing a burst of commits into one render pass.
pub fn redraw_queued_outputs(state: &mut State) {
    loop {
        let Some(kms) = state.backend.kms() else {
            return;
        };
        let Some((node, crtc, target)) = kms.devices.iter().find_map(|(node, device)| {
            device
                .surfaces
                .iter()
                .find(|(_, surface)| surface.redraw_state.is_queued())
                .map(|(crtc, surface)| (*node, *crtc, surface.frame_clock.next_presentation_time()))
        }) else {
            return;
        };
        let released = signal_commit_timers(state, node, crtc, target);
        state.clear_blockers(released);
        let released = render_surface(state, node, crtc, target);
        state.clear_blockers(released);
    }
}

/// Lets through the timed commits due by the frame about to be rendered, so
/// they make it into that frame.
fn signal_commit_timers(
    state: &mut State,
    node: DrmNode,
    crtc: crtc::Handle,
    target_presentation_time: Duration,
) -> ReleasedClients {
    let mut released = ReleasedClients::default();
    let State {
        backend,
        shell,
        input,
        ..
    } = state;
    let Some(surface) = backend
        .kms()
        .and_then(|kms| kms.devices.get_mut(&node))
        .and_then(|device| device.surfaces.get_mut(&crtc))
    else {
        return released;
    };
    surface.commit_timers_waiting = present::signal_commit_timers(
        shell,
        &surface.output,
        &input.cursor,
        target_presentation_time,
        &mut released,
    );
    released
}

/// One frame for one output. Returns the clients whose FIFO barriers it
/// released.
fn render_surface(
    state: &mut State,
    node: DrmNode,
    crtc: crtc::Handle,
    target_presentation_time: Duration,
) -> ReleasedClients {
    let mut released = ReleasedClients::default();
    let handle = state.common.event_loop_handle.clone();

    let State {
        backend,
        shell,
        common,
        config,
        input,
        text,
        capture,
        ..
    } = state;
    let blur_config = BlurConfig::new(&config.current.appearance, &config.current.glass);
    let Some(kms) = backend.kms() else {
        return released;
    };

    // Field-split so the renderer (gpu_manager) and the surface (devices) can
    // be borrowed at the same time.
    let KmsState {
        devices,
        gpu_manager,
        registry,
        force_primary,
        primary_render_node,
        ..
    } = kms;
    let Some(device) = devices.get_mut(&node) else {
        return released;
    };
    let Some(surface) = device.surfaces.get_mut(&crtc) else {
        return released;
    };

    // A blanked panel has no CRTC to commit to. The request is dropped rather
    // than parked, because waking up queues its own redraw.
    if !surface.powered {
        if let Some(token) = surface.redraw_state.cancel() {
            handle.remove(token);
        }
        shell.output_drew_locked(&surface.output);
        return released;
    }

    // Consume the render request, keeping hold of a still-pending estimated
    // vblank timer: whether it is kept, cancelled or replaced depends on how
    // this frame goes.
    let estimated_vblank = match std::mem::take(&mut surface.redraw_state) {
        RedrawState::Queued => None,
        RedrawState::WaitingForEstimatedVBlankAndQueued(token) => Some(token),
        other => {
            // Not queued; nothing asked for this frame.
            surface.redraw_state = other;
            return released;
        }
    };

    if !device.drm.is_active() {
        // Another VT owns the hardware; rendering resumes on ActivateSession.
        if let Some(token) = estimated_vblank {
            handle.remove(token);
        }
        return released;
    }
    surface.retry_frame = false;
    surface.present_watch.rendering(&surface.output);

    // Animate to the instant this frame will *reach the screen*, not to
    // "now": springs get sampled at display time, which is what keeps motion
    // velocity constant even when render times wobble.
    shell.advance_output_animations(&surface.output, target_presentation_time, None);
    let animating = shell.is_animating_on(&surface.output);

    let Some(monitor) = shell.monitor(&surface.output) else {
        if let Some(token) = estimated_vblank {
            handle.remove(token);
        }
        return released;
    };
    // Closing snapshots belong to the primary context. A local target must
    // not sample another context's texture, even when both GPUs share formats.
    let primary_only = *force_primary
        || monitor.workspaces().iter().any(|w| !w.closing().is_empty())
        || monitor.watched_agent_output().is_some()
        || monitor.spacecontrol().is_visible();
    let route = surface.route.choose(
        *primary_render_node == surface.render_node,
        primary_only,
        surface.can_render_locally,
    );
    let source = match route {
        Route::Local => surface.render_node,
        Route::CopyFromPrimary => *primary_render_node,
    };
    let key = registry.key(source);
    if surface.renderer_key != key {
        tracing::info!(output = surface.output.name(), ?route, %source, target = %surface.render_node, "composition route changed");
        surface.reset_resources(key);
    }
    let started = std::time::Instant::now();
    let renderer = match route {
        Route::Local => gpu_manager.single_renderer(&source),
        Route::CopyFromPrimary => {
            gpu_manager.renderer(&source, &surface.render_node, surface.compositor.format())
        }
    };
    let mut renderer = match renderer {
        Ok(renderer) => renderer,
        Err(err) => {
            tracing::warn!(%err, "failed to create the multi renderer");
            surface.route.failed(route);
            surface.retry_frame = true;
            queue_estimated_vblank_timer(
                &handle,
                surface,
                node,
                crtc,
                estimated_vblank,
                target_presentation_time,
                animating,
            );
            return released;
        }
    };

    let scale = Scale::from(surface.output.current_scale().fractional_scale());

    // Backdrops blur the framebuffer as they are drawn, so all the frame owes
    // them is the pyramids they cached last time and the bounds to clip to.
    let transform = surface.output.current_transform();
    let bounds: Rectangle<i32, Physical> =
        Rectangle::from_size(monitor.geometry().size.to_physical_precise_round(scale));
    let scanout = gaming::scanout_tile(monitor);
    let fullscreen = scanout.is_some();
    let demand = shell.display_demand(monitor, &config.current.compositor.gaming, |tile| {
        wants_async_presentation(tile.surface())
    });
    follow_vrr_demand(surface, monitor.config().vrr, demand.vrr);
    let game = scanout
        .filter(|_| demand.tearing)
        .map(|tile| Id::from(tile.surface()));
    let RenderPlan { content, blur } = FrameRequest { bounds, transform }.prepare(
        SceneSnapshot {
            locked: shell.lock_screen.is_active(),
            fullscreen,
            blur: blur_config,
        },
        &mut surface.blur,
        &mut surface.corners,
        || surface.canvases.begin_frame(),
    );
    let elements = rendering::output_elements(
        shell,
        monitor,
        &mut renderer,
        &mut GlesDecorator::new(blur, &mut surface.corners, &mut surface.canvases),
        &mut input.cursor,
        input.pointer_location,
        scale,
        &mut FrameStyle::new(
            &config.current.appearance,
            scale.y,
            monitor.geometry().loc,
            text,
            shell.focused_window_id(),
            input.hovered_control,
        ),
    );

    content.observe(
        || OutputDamageTracker::from_output(&surface.output),
        &elements,
    );

    let mut outcome = RenderOutcome::Failed;
    // A fullscreen client's buffer may be in a format the swapchain is not;
    // the plane only has to accept it.
    // The wave samples the scene beneath it. Keep that scene in the
    // framebuffer for the duration of the pulse, including fullscreen video.
    let flags = if monitor.wave_active() {
        FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT
    } else if fullscreen {
        FrameFlags::DEFAULT | FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT_ANY
    } else {
        FrameFlags::DEFAULT
    };
    match surface
        .compositor
        .render_frame(&mut renderer, &elements, CLEAR_COLOR, flags)
    {
        Ok(result) => {
            present::track_primary_scanout(shell, &surface.output, &input.cursor, &result.states);
            // A locked frame counts once it is on the screen, not when it is
            // drawn: KMS can still refuse it and keep the desktop up.
            if result.is_empty && surface.shows_locked_frame && shell.is_locked() {
                shell.output_drew_locked(&surface.output);
            }
            if let Some(feedback) = &surface.feedback {
                present::send_dmabuf_feedback(
                    shell,
                    &surface.output,
                    &feedback.render,
                    &feedback.scanout,
                    &result.states,
                );
            }
            let mut sync_failed = false;
            if result.needs_sync() {
                // The swapchain buffer is still being written by the GPU;
                // queueing it unfinished would tear.
                if let PrimaryPlaneElement::Swapchain(element) = &result.primary_element
                    && let Err(err) = element.sync.wait()
                {
                    tracing::warn!(?err, "discarding unsynchronized frame");
                    sync_failed = true;
                }
            }

            if result.is_empty && !sync_failed {
                outcome = RenderOutcome::NoDamage;
            }
            if ready_to_submit(result.is_empty, sync_failed) {
                let feedback =
                    present::take_presentation_feedbacks(shell, &surface.output, &result.states);
                let shape = FrameShape {
                    game_on_primary: matches!(
                        &result.primary_element,
                        PrimaryPlaneElement::Element(element) if game.as_ref() == Some(element.id())
                    ),
                    other_planes_used: !result.overlay_elements.is_empty()
                        || result.cursor_element.is_some(),
                    commit_pending: surface.compositor.surface().commit_pending(),
                };
                let primary_buffer = match &result.primary_element {
                    PrimaryPlaneElement::Element(element) => {
                        match element.underlying_storage(&mut renderer) {
                            Some(UnderlyingStorage::Wayland(buffer)) => Some(buffer.clone()),
                            _ => None,
                        }
                    }
                    PrimaryPlaneElement::Swapchain(_) => None,
                };

                let flip = match (&game, surface.tearing.as_mut()) {
                    (Some(_), Some(tearing)) => tearing.try_flip(
                        surface.compositor.surface(),
                        shape,
                        primary_buffer.clone(),
                        feedback,
                    ),
                    _ => FlipOutcome::Declined(feedback),
                };
                match flip {
                    FlipOutcome::Flipped => {
                        outcome = RenderOutcome::Submitted;
                        capture.mark_output_damaged(&surface.output);
                    }
                    FlipOutcome::Declined(feedback) => {
                        match surface.compositor.queue_frame(feedback) {
                            Ok(()) => {
                                outcome = RenderOutcome::Submitted;
                                capture.mark_output_damaged(&surface.output);
                                if let Some(tearing) = surface.tearing.as_mut() {
                                    let layout =
                                        primary_buffer.as_deref().and_then(BufferLayout::of);
                                    tearing.synced(shape, layout);
                                }
                            }
                            Err(err) => {
                                tracing::warn!(%err, output = surface.output.name(), "failed to queue frame");
                            }
                        }
                    }
                }
            }
        }
        Err(err) => {
            // Happens legitimately across VT switches.
            tracing::warn!(%err, output = surface.output.name(), "failed to render frame");
        }
    }

    tracing::trace!(
        output = surface.output.name(),
        ?route,
        ?outcome,
        prepare_us = started.elapsed().as_micros() as u64,
        late = surface.frame_clock.now() > target_presentation_time,
        "frame prepared"
    );
    let now = common.start_time.elapsed();
    let cycle = surface.current_refresh_cycle();
    present::send_frame_callbacks(shell, &surface.output, &input.cursor, now, cycle);
    present::signal_fifo_barriers(shell, &surface.output, &input.cursor, cycle, &mut released);

    if outcome == RenderOutcome::Submitted {
        surface.locked_frame_in_flight = Some(shell.is_locked());
        // The real vblank takes over: it anchors the frame clock and decides
        // whether another frame follows.
        if let Some(token) = estimated_vblank {
            handle.remove(token);
        }
        surface.redraw_state = RedrawState::WaitingForVBlank {
            redraw_needed: false,
        };
        surface
            .present_watch
            .queued(surface.frame_clock.now(), &surface.output);
        arm_present_watch(&handle, surface, node, crtc);
    } else {
        if outcome == RenderOutcome::Failed {
            surface.route.failed(route);
            surface.compositor.reset_buffers();
            surface.retry_frame = true;
        }
        // Nothing reached KMS, so no vblank will fire. A timer at the
        // estimated presentation instant keeps the cycle honest: animations
        // tick at the refresh rate instead of as fast as the CPU can loop,
        // and an idle output schedules nothing at all after it fires.
        queue_estimated_vblank_timer(
            &handle,
            surface,
            node,
            crtc,
            estimated_vblank,
            target_presentation_time,
            animating,
        );
    }
    released
}

/// Switches adaptive sync the way the content wants, within what the
/// connector can do without a visible modeset.
fn follow_vrr_demand(surface: &mut Surface, policy: Vrr, wanted: bool) {
    let immediate = policy != Vrr::OnDemand;
    let switchable = match surface.vrr_support {
        VrrSupport::Supported => true,
        VrrSupport::RequiresModeset => immediate,
        VrrSupport::NotSupported => false,
    };
    let current = surface.compositor.vrr_enabled();
    let now = surface.frame_clock.now();
    let Some(target) = surface
        .vrr_gate
        .decide(wanted && switchable, current, immediate, now)
    else {
        return;
    };

    match surface.compositor.use_vrr(target) {
        Ok(()) => {
            surface
                .frame_clock
                .set_vrr(surface.compositor.vrr_enabled());
            tracing::info!(
                output = surface.output.name(),
                enabled = target,
                "adaptive sync switched"
            );
        }
        Err(err) => {
            tracing::warn!(%err, output = surface.output.name(), "the driver refused adaptive sync");
            surface.vrr_support = VrrSupport::NotSupported;
        }
    }
}

/// Parks the redraw cycle on a timer that fires when the vblank *would have*.
fn queue_estimated_vblank_timer(
    handle: &calloop::LoopHandle<'static, State>,
    surface: &mut Surface,
    node: DrmNode,
    crtc: crtc::Handle,
    existing: Option<RegistrationToken>,
    target_presentation_time: Duration,
    animating: bool,
) {
    if let Some(token) = existing {
        // The timer from the previous no-damage frame has not fired yet;
        // rescheduling would only push the tick later.
        surface.redraw_state = RedrawState::WaitingForEstimatedVBlank(token);
        return;
    }

    let duration = estimated_vblank_delay(
        target_presentation_time,
        surface.frame_clock.now(),
        surface.frame_clock.refresh_interval(),
        surface.retry_frame,
    );
    match handle.insert_source(Timer::from_duration(duration), move |_, _, state| {
        on_estimated_vblank(state, node, crtc);
        TimeoutAction::Drop
    }) {
        Ok(token) => {
            surface.redraw_state = RedrawState::WaitingForEstimatedVBlank(token);
        }
        Err(err) => {
            // Pathological; degrade to an immediate requeue so a running
            // animation survives, even if it burns CPU until the next real
            // frame lands.
            tracing::error!(%err, "failed to schedule the estimated vblank timer");
            surface.redraw_state = if animating {
                RedrawState::Queued
            } else {
                RedrawState::Idle
            };
        }
    }
}

/// Starts checking that the frame just queued reaches the screen. One timer
/// per output, re-aimed at whichever frame is held when it fires, so a busy
/// output wakes it about once a second and an idle one not at all.
pub fn arm_present_watch(
    handle: &calloop::LoopHandle<'static, State>,
    surface: &mut Surface,
    node: DrmNode,
    crtc: crtc::Handle,
) {
    if !surface
        .present_watch
        .needs_timer(surface.redraw_state.awaiting_flip())
    {
        return;
    }
    match handle.insert_source(Timer::from_duration(PATIENCE), move |_, _, state| {
        on_present_watch(state, node, crtc)
    }) {
        Ok(token) => surface.present_watch.timer = Some(token),
        Err(err) => tracing::debug!(%err, "cannot watch for frames reaching the screen"),
    }
}

fn on_present_watch(state: &mut State, node: DrmNode, crtc: crtc::Handle) -> TimeoutAction {
    let Some(device) = state
        .backend
        .kms()
        .and_then(|kms| kms.devices.get_mut(&node))
    else {
        return TimeoutAction::Drop;
    };
    let active = device.drm.is_active();
    let Some(surface) = device.surfaces.get_mut(&crtc) else {
        return TimeoutAction::Drop;
    };

    if !active {
        surface.present_watch.forget();
    }
    match surface
        .present_watch
        .check(surface.frame_clock.now(), &surface.output)
    {
        Some(remaining) => TimeoutAction::ToDuration(remaining),
        None => {
            if active && matches!(surface.redraw_state, RedrawState::WaitingForVBlank { .. }) {
                tracing::warn!(
                    output = surface.output.name(),
                    "no page flip event came; rendering again"
                );
                surface.forget_lost_flip();
                if surface.redraw_state.awaiting_flip() {
                    return TimeoutAction::ToDuration(PATIENCE);
                }
            }
            surface.present_watch.timer = None;
            TimeoutAction::Drop
        }
    }
}

/// The stand-in for a vblank that never came: keep animations ticking, or go
/// back to sleep.
fn on_estimated_vblank(state: &mut State, node: DrmNode, crtc: crtc::Handle) {
    let State { backend, shell, .. } = state;
    let Some(kms) = backend.kms() else {
        return;
    };
    let Some(surface) = kms
        .devices
        .get_mut(&node)
        .and_then(|device| device.surfaces.get_mut(&crtc))
    else {
        return;
    };

    let needs_frame = surface.retry_frame
        || shell.is_animating_on(&surface.output)
        || surface.commit_timers_waiting
        || surface.vrr_gate.is_pending();
    if !surface
        .redraw_state
        .presented(PresentationEvent::Estimated, needs_frame)
    {
        tracing::debug!(state = ?surface.redraw_state, "ignoring stale estimated vblank");
        return;
    }
    start_refresh_cycle(state, node, crtc);
}

/// Answers the surfaces that already had their turn in the cycle that just
/// ended. A queued frame answers them itself once it is drawn.
fn start_refresh_cycle(state: &mut State, node: DrmNode, crtc: crtc::Handle) {
    let State {
        backend,
        shell,
        common,
        input,
        ..
    } = state;
    let Some(surface) = backend
        .kms()
        .and_then(|kms| kms.devices.get_mut(&node))
        .and_then(|device| device.surfaces.get_mut(&crtc))
    else {
        return;
    };
    surface.refresh_cycle = CurrentCycle::begin(surface.frame_clock.now());
    if surface.redraw_state.is_queued() {
        return;
    }
    let cycle = surface.current_refresh_cycle();
    let mut released = ReleasedClients::default();
    let now = common.start_time.elapsed();
    present::send_frame_callbacks(shell, &surface.output, &input.cursor, now, cycle);
    present::signal_fifo_barriers(shell, &surface.output, &input.cursor, cycle, &mut released);
    state.clear_blockers(released);
}

/// The hardware told us a frame lit up: anchor the frame clock, resolve
/// presentation feedback, and keep the redraw cycle going if anything wants
/// another frame.
pub fn on_vblank(
    state: &mut State,
    node: DrmNode,
    crtc: crtc::Handle,
    metadata: Option<DrmEventMetadata>,
) {
    let State { backend, shell, .. } = state;
    let Some(kms) = backend.kms() else {
        return;
    };
    let Some(device) = kms.devices.get_mut(&node) else {
        return;
    };
    let Some(surface) = device.surfaces.get_mut(&crtc) else {
        return;
    };
    let needs_frame = shell.is_animating_on(&surface.output)
        || surface.commit_timers_waiting
        || surface.vrr_gate.is_pending();
    if !surface
        .redraw_state
        .presented(PresentationEvent::VBlank, needs_frame)
    {
        return;
    }
    surface
        .present_watch
        .presented(surface.frame_clock.now(), &surface.output);
    if let Some(locked) = surface.locked_frame_in_flight.take() {
        surface.shows_locked_frame = locked;
        if locked {
            shell.output_drew_locked(&surface.output);
        }
    }

    // The moment of presentation, straight from the driver when it can say.
    let (presentation_time, sequence) = match &metadata {
        Some(metadata) => {
            let time = match metadata.time {
                DrmEventTime::Monotonic(time) => time,
                // A realtime stamp is useless against a monotonic clock.
                DrmEventTime::Realtime(_) => Duration::ZERO,
            };
            (time, metadata.sequence)
        }
        None => (Duration::ZERO, 0),
    };

    let time = if presentation_time.is_zero() {
        surface.frame_clock.now()
    } else {
        presentation_time
    };

    // An async flip is invisible to `DrmCompositor`, so its event must not be
    // reported as the vsync frame it is waiting on. Nor does it anchor the
    // frame clock: it did not land on a vblank.
    if let Some(mut feedback) = surface.tearing.as_mut().and_then(Tearing::complete) {
        feedback.presented::<_, smithay::utils::Monotonic>(
            time,
            Refresh::Unknown,
            sequence as u64,
            wp_presentation_feedback::Kind::HwCompletion,
        );
    } else {
        match surface.compositor.frame_submitted() {
            Ok(Some(mut feedback)) => {
                let refresh = surface
                    .frame_clock
                    .refresh_interval()
                    .map(Refresh::Fixed)
                    .unwrap_or(Refresh::Unknown);
                let flags = wp_presentation_feedback::Kind::Vsync
                    | wp_presentation_feedback::Kind::HwCompletion
                    | wp_presentation_feedback::Kind::HwClock;
                feedback.presented::<_, smithay::utils::Monotonic>(
                    time,
                    refresh,
                    sequence as u64,
                    flags,
                );
            }
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(%err, "failed to mark frame as submitted");
            }
        }
        if let Some(tearing) = surface.tearing.as_mut() {
            tearing.vsync_presented();
        }
        surface.frame_clock.presented(presentation_time);
    }
    start_refresh_cycle(state, node, crtc);
}

fn ready_to_submit(empty: bool, failed: bool) -> bool {
    !empty && !failed
}

#[cfg(test)]
mod tests {
    #[test]
    fn never_queue_an_unsynchronized_or_empty_frame() {
        assert!(!super::ready_to_submit(false, true));
        assert!(!super::ready_to_submit(true, false));
        assert!(super::ready_to_submit(false, false));
    }
}
