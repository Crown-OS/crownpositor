//! The DRM/KMS backend: real GPUs, real outputs, libinput input.
//!
//! Ownership layout mirrors the hardware. [`KmsState`] owns the seat session
//! and one [`Device`] per GPU; each device will own one rendering surface per
//! connected monitor (Step 3). GLES contexts live inside the [`GpuManager`],
//! which hands out a [`MultiRenderer`] that can composite a client buffer
//! living on any GPU onto any output — single-GPU machines simply never hit
//! the copy path.
//!
//! The graphics-API switch ([`GraphicsApi`]) decides who *allocates* the
//! scanout buffers (GBM vs Vulkan); see [`crate::backend::render`] for the
//! shape of that seam.

pub use crownpositor_backend_kms::crtc_pool;
pub mod deep_color;
pub mod device;
pub use crownpositor_backend_kms::estimated_vblank;
pub use crownpositor_backend_kms::feedback;
pub use crownpositor_backend_kms::hdr_signal;
use crownpositor_backend_kms::hotplug::{PlugEvent, plug_events};
pub mod head;
pub mod head_names;
pub mod lighting;
pub use crownpositor_backend_kms::present_watch;
pub use crownpositor_backend_kms::props;
pub use crownpositor_gpu::primary_gpu;
pub mod reconfigure;
pub mod renderer;
pub mod surface;
pub use crownpositor_backend_kms::tearing;
pub use crownpositor_backend_kms::vrr;
pub use crownpositor_gpu::vulkan;

use std::{
    collections::{HashMap, HashSet},
    path::Path,
    time::Instant,
};

use anyhow::Context as _;
use smithay::{
    backend::{
        drm::{DrmDevice, DrmDeviceFd, DrmEvent, DrmNode, NodeType},
        egl::context::ContextPriority,
        input::InputEvent,
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{ImportDma, multigpu::gbm::GbmGlesBackend},
        session::{Event as SessionEvent, Session, libseat::LibSeatSession},
        udev::{UdevBackend, UdevEvent},
    },
    output::Output,
    reexports::{drm::Device as _, input::Libinput, rustix::fs::OFlags},
    utils::DeviceFd,
    wayland::dmabuf::{DmabufFeedback, DmabufFeedbackBuilder, DmabufGlobal},
    wayland::{
        drm_lease::DrmLeaseState,
        drm_syncobj::{DrmSyncobjState, supports_syncobj_eventfd},
    },
};

pub use crate::backend::kms::surface::redraw_queued_outputs;
pub use crate::backend::kms::{device::Device, vulkan::VulkanContext};
use crate::utils::output_setting::output_setting;
use crate::{
    backend::render::{GraphicsApi, KmsGpuManager, KmsRenderer},
    state::{BackendState, Exit, State},
};
use smithay::reexports::drm::control::{connector, crtc};

/// KMS-specific failures, typed so callers can tell "this GPU is unusable"
/// (skip it) from "the seat is unusable" (abort the backend).
#[derive(Debug, thiserror::Error)]
pub enum KmsError {
    #[error("failed to create the libseat session: {0}")]
    Session(#[from] smithay::backend::session::libseat::Error),
    #[error("libinput could not take seat {seat}")]
    SeatAssignment { seat: String },
    #[error("failed to enumerate GPUs: {0}")]
    Udev(#[from] std::io::Error),
    #[error("seat {seat} has no GPU")]
    NoGpu { seat: String },
    #[error("failed to open DRM device {path}: {source}")]
    OpenDevice {
        path: String,
        source: smithay::backend::session::libseat::Error,
    },
    #[error("failed to initialize DRM on {path}: {source}")]
    Drm {
        path: String,
        source: smithay::backend::drm::DrmError,
    },
    #[error("failed to initialize GBM on {path}: {source}")]
    Gbm {
        path: String,
        source: std::io::Error,
    },
    #[error("failed to add GPU {node} to the renderer: {0}", node = .1)]
    AddNode(smithay::backend::egl::Error, DrmNode),
    #[error("the GPU manager failed: {0}")]
    GpuManager(String),
}

pub struct KmsState {
    pub session: LibSeatSession,
    pub libinput: Libinput,
    pub gpu_manager: KmsGpuManager,
    pub registry: crownpositor_gpu::registry::GpuRegistry,
    force_primary: bool,
    /// Which API allocates scanout buffers. Fixed for the session.
    pub api: GraphicsApi,
    /// Present only when `api` is Vulkan *and* the instance came up.
    pub vulkan: Option<VulkanContext>,
    /// The default GPU for client buffers, capture and cross-device fallback.
    pub primary_node: DrmNode,
    pub primary_render_node: DrmNode,
    pub devices: HashMap<DrmNode, Device>,
    pub dmabuf_global: Option<DmabufGlobal>,
    pub dmabuf_feedback: Option<DmabufFeedback>,
    /// While the GPUs present at startup are opened: heads are registered
    /// but not lit, so the layout is resolved once across every GPU.
    pub cold_plug: bool,
    /// The plugged-in mice and trackpads, to apply changed settings to.
    pub pointer_devices: Vec<smithay::reexports::input::Device>,
}

impl KmsState {
    /// A renderer targeting the primary GPU for import checks and offscreen work.
    pub fn primary_renderer(&mut self) -> Result<KmsRenderer<'_>, KmsError> {
        self.gpu_manager
            .single_renderer(&self.primary_render_node)
            .map_err(|err| KmsError::GpuManager(err.to_string()))
    }

    pub fn can_import_dmabuf(
        &mut self,
        dmabuf: &smithay::backend::allocator::dmabuf::Dmabuf,
    ) -> bool {
        let imported = self
            .primary_renderer()
            .is_ok_and(|mut renderer| renderer.import_dmabuf(dmabuf, None).is_ok());
        if imported {
            self.registry.imported(dmabuf);
        }
        imported
    }

    /// Schedules a frame: flips each matching surface's state machine to
    /// "queued". The actual render runs after the current dispatch cycle
    /// drains, in [`surface::redraw_queued_outputs`] — so a burst of client
    /// commits coalesces into one frame.
    pub fn queue_redraw(&mut self, output: Option<&Output>) {
        for device in self.devices.values_mut() {
            for surface in device.surfaces.values_mut() {
                if output.is_none_or(|output| *output == surface.output) {
                    surface.redraw_state = std::mem::take(&mut surface.redraw_state).queue();
                }
            }
        }
    }
}

pub fn init(state: &mut State) -> anyhow::Result<()> {
    let (session, session_notifier) = LibSeatSession::new().map_err(KmsError::Session)?;
    let seat_name = session.seat();
    tracing::info!(seat = seat_name, "libseat session created");

    // Input: libinput drives every seat device, suspended/resumed with the VT.
    let mut libinput =
        Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.clone().into());
    libinput
        .udev_assign_seat(&seat_name)
        .map_err(|()| KmsError::SeatAssignment {
            seat: seat_name.clone(),
        })?;

    let udev_backend = UdevBackend::new(&seat_name).map_err(KmsError::Udev)?;

    // High-priority EGL contexts so a heavyweight client cannot starve the
    // compositor's own GPU work — the difference between a stutter in a game
    // and a stutter in the whole desktop.
    let gpu_manager =
        KmsGpuManager::new(GbmGlesBackend::with_context_priority(ContextPriority::High))
            .map_err(|err| KmsError::GpuManager(err.to_string()))?;

    let api = GraphicsApi::detect();
    let vulkan = match api {
        GraphicsApi::Vulkan => match VulkanContext::try_new() {
            Ok(context) => Some(context),
            Err(err) => {
                tracing::warn!(%err, "vulkan requested but unavailable, allocations fall back to GBM");
                None
            }
        },
        GraphicsApi::EglGles3 => None,
    };

    // A seat with no GPU is not something this backend can drive.
    let primary_path = primary_gpu::ranked(&seat_name)
        .map_err(KmsError::Udev)?
        .into_iter()
        .next()
        .ok_or_else(|| KmsError::NoGpu {
            seat: seat_name.clone(),
        })?;
    let primary_node = DrmNode::from_path(&primary_path)
        .with_context(|| format!("not a DRM node: {}", primary_path.display()))?;
    let primary_render_node = render_node_for(primary_node);
    tracing::info!(node = %primary_node, render = %primary_render_node, ?api, "initial primary GPU candidate");

    state.backend = BackendState::Kms(Box::new(KmsState {
        session,
        libinput: libinput.clone(),
        gpu_manager,
        registry: Default::default(),
        force_primary: false,
        api,
        vulkan,
        primary_node,
        primary_render_node,
        devices: HashMap::new(),
        dmabuf_global: None,
        dmabuf_feedback: None,
        cold_plug: true,
        pointer_devices: Vec::new(),
    }));

    // Cold-plug: the GPUs that were present before we started listening.
    for (device_id, path) in udev_backend.device_list() {
        match DrmNode::from_dev_id(device_id) {
            Ok(node) => {
                if let Err(err) = device_added(state, node, path) {
                    tracing::error!(%err, %node, "skipping GPU");
                }
            }
            Err(err) => tracing::warn!(%err, device_id, "udev listed a non-DRM device"),
        }
    }
    select_primary(state)?;
    if let Some(kms) = state.backend.kms() {
        kms.cold_plug = false;
        kms.rename_heads_that_are_off();
    }
    bring_up_all(state);
    init_dmabuf(state)?;
    init_syncobj(state);

    let handle = state.common.event_loop_handle.clone();
    handle
        .insert_source(
            LibinputInputBackend::new(libinput),
            |mut event, _, state| {
                // Device defaults are applied here rather than inside
                // `process_input_event`: that is generic over the backend, and only
                // libinput has a device with settings on it to configure.
                match &mut event {
                    InputEvent::DeviceAdded { device } => {
                        crate::input::libinput::apply_defaults(device);
                        let input = &state.config.current.input;
                        if crate::input::libinput::apply_pointer_settings(device, input)
                            && let Some(kms) = state.backend.kms()
                        {
                            kms.pointer_devices.push(device.clone());
                        }
                    }
                    InputEvent::DeviceRemoved { device } => {
                        if let Some(kms) = state.backend.kms() {
                            kms.pointer_devices.retain(|known| *known != *device);
                        }
                    }
                    _ => {}
                }
                state.process_input_event(event);
            },
        )
        .map_err(|err| anyhow::anyhow!("failed to insert the libinput source: {err}"))?;

    handle
        .insert_source(session_notifier, |event, _, state| {
            let Some(kms) = state.backend.kms() else {
                return;
            };
            match event {
                SessionEvent::PauseSession => {
                    tracing::info!("session paused (VT switch away)");
                    kms.libinput.suspend();
                    for device in kms.devices.values_mut() {
                        device.drm.pause();
                        for surface in device.surfaces.values_mut() {
                            surface.reset_tearing();
                        }
                        // A leased client must not keep driving hardware that
                        // now belongs to another VT.
                        if let Some(lease_state) = device.lease_state.as_mut() {
                            lease_state.suspend();
                        }
                    }
                }
                SessionEvent::ActivateSession => {
                    tracing::info!("session activated (VT switch back)");
                    if let Err(err) = kms.libinput.resume() {
                        tracing::error!(?err, "failed to resume libinput");
                    }
                    let handle = state.common.event_loop_handle.clone();
                    for (node, device) in &mut kms.devices {
                        if let Err(err) = device.drm.activate(false) {
                            tracing::error!(%err, node = %device.node, "failed to reactivate DRM");
                        }
                        for (crtc, surface) in &mut device.surfaces {
                            // The other VT scribbled over the planes; buffer
                            // ages are meaningless now, so force full redraws.
                            surface.compositor.reset_buffers();
                            if let Err(err) = surface.compositor.reset_state() {
                                tracing::warn!(%err, output = surface.output.name(), "failed to read the CRTC state again");
                            }
                            surface.forget_lost_flip();
                            // Only for a flip that could not be retired: the
                            // watch may have ended during the pause.
                            surface::arm_present_watch(&handle, surface, *node, *crtc);
                            surface.reset_tearing();
                            // A panel blanked before the switch stays blanked,
                            // but its CRTC was reset, so the state has to be
                            // re-asserted rather than assumed.
                            surface.powered = true;
                        }
                        if let Some(lease_state) = device.lease_state.as_mut() {
                            lease_state.resume::<State>();
                        }
                    }
                    // Everything on screen is stale after a VT switch.
                    state.backend.queue_redraw(None);
                    // The other VT may have left its own ramps on the CRTCs.
                    state.display_gamma.forget_all();
                    state.apply_output_color();
                    rescan_after_vt_return(state);
                }
            }
        })
        .map_err(|err| anyhow::anyhow!("failed to insert the session source: {err}"))?;

    handle
        .insert_source(udev_backend, |event, _, state| match event {
            UdevEvent::Added { device_id, path } => match DrmNode::from_dev_id(device_id) {
                Ok(node) => {
                    if let Err(err) = device_added(state, node, &path) {
                        tracing::error!(%err, %node, "failed to bring up hotplugged GPU");
                    }
                }
                Err(err) => tracing::warn!(%err, device_id, "hotplugged a non-DRM device"),
            },
            UdevEvent::Changed { device_id } => {
                // A scan now would take the change from the scanner while no
                // head can be lit; the rescan on return finds it instead.
                if state
                    .backend
                    .kms()
                    .is_some_and(|kms| !kms.session.is_active())
                {
                    tracing::info!("connector change while another VT has the seat");
                    return;
                }
                if let Ok(node) = DrmNode::from_dev_id(device_id) {
                    tracing::info!(%node, "GPU reported a connector change");
                    device_changed(state, node);
                }
            }
            UdevEvent::Removed { device_id } => {
                // Not `DrmNode::from_dev_id`: it reads sysfs, and the kernel
                // can remove the device's sysfs entry before this event comes.
                let node = state.backend.kms().and_then(|kms| {
                    kms.devices
                        .keys()
                        .find(|node| node.dev_id() == device_id)
                        .copied()
                });
                if let Some(node) = node {
                    device_removed(state, node);
                }
            }
        })
        .map_err(|err| anyhow::anyhow!("failed to insert the udev source: {err}"))?;

    Ok(())
}

/// Validate the renderer before publishing a primary. A DRM fd by itself
/// says nothing about whether EGL can create a usable context.
fn select_primary(state: &mut State) -> Result<(), KmsError> {
    let Some(kms) = state.backend.kms() else {
        return Ok(());
    };
    let seat = kms.session.seat();
    let explicit_sync = state.wayland.drm_syncobj_state.is_some();
    let ranked: Vec<_> = primary_gpu::ranked(&seat)
        .unwrap_or_default()
        .iter()
        .filter_map(|path| DrmNode::from_path(path).ok())
        .collect();
    let mut nodes: Vec<_> = kms.devices.keys().copied().collect();
    nodes.sort_by_key(|node| {
        (
            ranked.iter().position(|n| n == node).unwrap_or(usize::MAX),
            node.dev_id(),
        )
    });
    if explicit_sync {
        nodes.retain(|node| supports_syncobj_eventfd(kms.devices[node].drm.device_fd()));
    }
    for node in nodes {
        if let Err(err) = renderer::attach_renderer(state, node) {
            tracing::warn!(%node,%err,"cannot composite on GPU, trying next candidate");
            continue;
        }
        let Some(kms) = state.backend.kms() else {
            break;
        };
        let device = &kms.devices[&node];
        kms.force_primary = primary_gpu::requested_device() == Some(node);
        kms.primary_node = node;
        kms.primary_render_node = device.render_node;
        tracing::info!(%node, "selected a working primary renderer");
        return Ok(());
    }
    Err(KmsError::NoGpu { seat })
}

/// Picks up the monitors plugged in or out while another VT had the seat.
/// It runs once the session is active again, so a new head can be lit.
fn rescan_after_vt_return(state: &mut State) {
    let nodes: Vec<DrmNode> = state
        .backend
        .kms()
        .map(|kms| kms.devices.keys().copied().collect())
        .unwrap_or_default();
    state.common.event_loop_handle.insert_idle(move |state| {
        for node in nodes {
            device_changed(state, node);
        }
    });
}

/// The render node for a card node, falling back to the card node itself
/// (some SoCs render and scan out through the same node).
fn render_node_for(node: DrmNode) -> DrmNode {
    node.node_with_type(NodeType::Render)
        .and_then(Result::ok)
        .unwrap_or(node)
}

fn device_added(state: &mut State, node: DrmNode, path: &Path) -> Result<(), KmsError> {
    let handle = state.common.event_loop_handle.clone();
    let display_handle = state.common.display_handle.clone();
    let Some(kms) = state.backend.kms() else {
        return Ok(());
    };
    if kms.devices.contains_key(&node) {
        return Ok(());
    }

    // Each step below can block in the driver, so a session that never lights
    // up says in the log which GPU and which step it stopped at.
    let started = Instant::now();
    tracing::info!(%node, path = %path.display(), "opening GPU");
    let fd = kms
        .session
        .open(
            path,
            OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
        )
        .map_err(|source| KmsError::OpenDevice {
            path: path.display().to_string(),
            source,
        })?;
    let fd = DrmDeviceFd::new(DeviceFd::from(fd));

    // `disable_connectors: true`: we own the full output configuration and
    // want a clean slate rather than whatever the boot splash left mapped.
    let (drm, drm_notifier) = DrmDevice::new(fd, true).map_err(|source| KmsError::Drm {
        path: path.display().to_string(),
        source,
    })?;
    let driver = drm
        .get_driver()
        .map(|driver| driver.name().to_string_lossy().into_owned())
        .unwrap_or_default();
    tracing::info!(%node, driver, "DRM device opened, its outputs switched off");

    // Cold-plug collects all candidates before probing EGL in rank order.
    let render_node = render_node_for(node);
    let drm_token = handle
        .insert_source(drm_notifier, move |event, metadata, state| match event {
            DrmEvent::VBlank(crtc) => {
                surface::on_vblank(state, node, crtc, metadata.take());
            }
            DrmEvent::Error(err) => {
                tracing::error!(%err, "DRM device error");
            }
        })
        .map_err(|err| KmsError::GpuManager(format!("failed to insert the DRM source: {err}")))?;

    tracing::info!(
        %node,
        %render_node,
        driver,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "GPU added"
    );
    kms.devices.insert(
        node,
        Device {
            node,
            render_node,
            address: head_names::device_address(node),
            drm,
            gbm: None,
            renderer: renderer::RendererState::Detached,
            scanner: smithay_drm_extras::drm_scanner::DrmScanner::new(),
            heads: HashMap::new(),
            surfaces: HashMap::new(),
            drm_token,
            // A GPU with no lease global is still perfectly usable; only VR
            // headsets and the like go without.
            lease_state: match DrmLeaseState::new::<State>(&display_handle, &node) {
                Ok(state) => Some(state),
                Err(err) => {
                    tracing::debug!(%err, %node, "no DRM lease global for this GPU");
                    None
                }
            },
            active_leases: HashMap::new(),
            leased_crtcs: HashSet::new(),
        },
    );

    // A connector on this GPU may share its name with a switched-off head
    // on another one.
    kms.rename_heads_that_are_off();
    // Pick up whatever monitors are already connected.
    device_changed(state, node);
    if state.backend.kms().is_some_and(|kms| !kms.cold_plug) {
        state.refresh_output_heads();
    }
    Ok(())
}

/// Reconciles the device's head registry with what is physically plugged in,
/// then lights up whatever the config says should be on.
///
/// The scanner is still used to *detect* plug and unplug, but its CRTC
/// assignment is deliberately ignored: it reserves one for every connected
/// connector, including ones the user has switched off, so it cannot answer
/// "is there a CRTC free for this monitor?" — which is the question `test`
/// exists to answer. `crtc::assign` does that instead.
fn device_changed(state: &mut State, node: DrmNode) {
    // Scan first, act second: the `head_*` functions need the whole `State`,
    // so the device borrow must not outlive the scan.
    let events = {
        let Some(device) = state
            .backend
            .kms()
            .and_then(|kms| kms.devices.get_mut(&node))
        else {
            return;
        };
        match device.scanner.scan_connectors(&device.drm) {
            Ok(scan) => plug_events(&scan),
            Err(err) => {
                tracing::error!(%err, %node, "failed to scan connectors");
                return;
            }
        }
    };

    if events.is_empty() {
        return;
    }
    let mut appeared = Vec::new();
    for event in events {
        match event {
            PlugEvent::Plugged(handle) => {
                let probed = state
                    .backend
                    .kms()
                    .and_then(|kms| kms.devices.get(&node))
                    .map(|device| &device.drm)
                    .and_then(|drm| head::Head::probe(drm, handle));

                let Some(mut probed) = probed else {
                    tracing::warn!(connector = ?handle, "connector has no usable modes, ignoring");
                    continue;
                };
                if let Some(kms) = state.backend.kms() {
                    probed.rename(kms.head_name(node, probed.interface, probed.interface_id));
                }

                // A VR headset and friends: the kernel says this is not part
                // of the desktop, so it must never be lit as an output. It is
                // offered for leasing instead, which is how its runtime gets
                // to drive it directly.
                let non_desktop = state
                    .backend
                    .kms()
                    .and_then(|kms| kms.devices.get(&node))
                    .is_some_and(|device| props::non_desktop(&device.drm, handle));

                if non_desktop {
                    offer_for_lease(state, node, handle, &probed);
                    continue;
                }

                if let Some(device) = state
                    .backend
                    .kms()
                    .and_then(|kms| kms.devices.get_mut(&node))
                {
                    device.heads.insert(handle, probed);
                }
                appeared.push(handle);
            }
            PlugEvent::Unplugged(handle) => {
                if let Some(device) = state
                    .backend
                    .kms()
                    .and_then(|kms| kms.devices.get_mut(&node))
                    && let Some(lease_state) = device.lease_state.as_mut()
                {
                    lease_state.withdraw_connector(handle);
                }
                surface::connector_disconnected(state, node, handle);
            }
        }
    }

    if state.backend.kms().is_some_and(|kms| kms.cold_plug) {
        return;
    }
    for connector in appeared {
        bring_up_head(state, node, connector);
    }
    state.reconcile_output_layout();
}

/// Lights every head registered during the cold plug that the config and
/// the arrangement saved for this set of monitors want on.
fn bring_up_all(state: &mut State) {
    state.sync_offline_heads();
    let mut waiting: Vec<(String, DrmNode, connector::Handle)> = state
        .backend
        .kms()
        .map(|kms| {
            kms.devices
                .iter()
                .flat_map(|(node, device)| {
                    device
                        .heads
                        .values()
                        .filter(|head| !head.state.is_enabled())
                        .map(|head| (head.name.clone(), *node, head.connector))
                })
                .collect()
        })
        .unwrap_or_default();
    waiting.sort_by(|left, right| left.0.cmp(&right.0));

    let names: Vec<&str> = waiting.iter().map(|(name, ..)| name.as_str()).collect();
    let lit: Vec<String> = state
        .connectors_to_light(&names)
        .into_iter()
        .map(str::to_owned)
        .collect();
    for (name, node, connector) in &waiting {
        if lit.contains(name) {
            let lighting_on_this_gpu: Vec<connector::Handle> = waiting
                .iter()
                .filter(|(other, other_node, _)| other_node == node && lit.contains(other))
                .map(|(.., other)| *other)
                .collect();
            light_head(state, *node, *connector, &lighting_on_this_gpu);
        } else {
            tracing::info!(output = name, "monitor stays off; the config disables it");
        }
    }
    state.refresh_output_heads();
}

/// Hands a non-desktop connector to `wp_drm_lease_v1` rather than lighting it.
fn offer_for_lease(
    state: &mut State,
    node: DrmNode,
    connector: connector::Handle,
    head: &head::Head,
) {
    let Some(device) = state
        .backend
        .kms()
        .and_then(|kms| kms.devices.get_mut(&node))
    else {
        return;
    };
    let Some(lease_state) = device.lease_state.as_mut() else {
        return;
    };

    tracing::info!(
        output = head.name,
        "connector is non-desktop, offering it for lease"
    );
    lease_state.add_connector::<State>(
        connector,
        head.name.clone(),
        head.identity.as_str().to_owned(),
    );
}

/// Lights a head that is currently off, using the config's mode.
///
/// The public door for "turn this monitor on". Hotplug reaches the same
/// [`light_head`] through [`bring_up_head`], which first asks whether the
/// config wants the monitor on, so the two paths cannot drift apart.
pub fn enable_configured_head(
    state: &mut State,
    node: DrmNode,
    connector: connector::Handle,
) -> anyhow::Result<()> {
    light_head(state, node, connector, &[]);

    let enabled = state
        .backend
        .kms()
        .and_then(|kms| kms.devices.get(&node))
        .and_then(|device| device.heads.get(&connector))
        .is_some_and(|head| head.state.is_enabled());

    anyhow::ensure!(enabled, "the monitor could not be brought up");
    Ok(())
}

/// Lights a newly appeared head up, unless the config or the arrangement
/// saved for this set of monitors has it off.
fn bring_up_head(state: &mut State, node: DrmNode, connector: connector::Handle) {
    let Some(name) = state
        .backend
        .kms()
        .and_then(|kms| kms.devices.get(&node))
        .and_then(|device| device.heads.get(&connector))
        .map(|head| head.name.clone())
    else {
        return;
    };
    state.sync_offline_heads();
    if !state.should_enable_head(&name) {
        tracing::info!(output = name, "monitor stays off; the config disables it");
        state.refresh_output_heads();
        return;
    }
    light_head(state, node, connector, &[]);
}

/// Lights a head with the config's mode on a free CRTC, whatever the config
/// says about whether it should be on. `lighting` are the heads that light
/// next, which the CRTC is chosen to leave room for.
fn light_head(
    state: &mut State,
    node: DrmNode,
    connector: connector::Handle,
    lighting: &[connector::Handle],
) {
    // Cloned out so the device borrow ends before `assign_crtc` needs its own.
    let head = state
        .backend
        .kms()
        .and_then(|kms| kms.devices.get(&node))
        .and_then(|device| device.heads.get(&connector))
        .cloned();
    let Some(head) = head else {
        return;
    };

    let setting =
        output_setting(&state.config.current, &head.name, head.identity.as_str()).cloned();

    if let Some(bpc) = setting.as_ref().and_then(|setting| setting.max_bpc)
        && !head.accepts_max_bpc(bpc)
    {
        tracing::warn!(
            output = head.name,
            bpc,
            supported = ?head.max_bpc,
            "the configured colour depth is outside what this connector accepts"
        );
    }

    let Some(drm_mode) = head.mode_for(setting.as_ref().and_then(|s| s.mode.as_deref())) else {
        return;
    };

    // Ask for a CRTC against the heads that are meant to be on, rather than
    // taking whatever the scanner reserved.
    let Some(crtc) = assign_crtc(state, node, connector, lighting) else {
        tracing::warn!(
            output = head.name,
            "no CRTC is free for this monitor; it stays dark"
        );
        state.refresh_output_heads();
        return;
    };

    if let Err(err) = renderer::attach_renderer(state, node) {
        tracing::error!(%err, output = head.name, "no renderer for this GPU; the monitor stays dark");
        state.refresh_output_heads();
        return;
    }
    if let Err(err) = surface::enable_head(state, node, connector, crtc, drm_mode) {
        tracing::error!(%err, "failed to bring up connector");
        renderer::release_when_idle(state, node);
    }
}

/// A CRTC for `connector`, keeping every already-lit head on the one it has.
/// It leaves room for the heads of `lighting` on this GPU when it can, so
/// that one of them does not lose the only CRTC that can drive it.
fn assign_crtc(
    state: &mut State,
    node: DrmNode,
    connector: connector::Handle,
    lighting: &[connector::Handle],
) -> Option<crtc::Handle> {
    let device = state.backend.kms()?.devices.get(&node)?;

    let lit: Vec<connector::Handle> = device
        .heads
        .values()
        .filter(|head| head.state.is_enabled())
        .map(|head| head.connector)
        .collect();
    let pinned: crtc_pool::Assignment = device
        .heads
        .values()
        .filter_map(|head| head.state.crtc().map(|crtc| (head.connector, crtc)))
        .collect();
    let next: Vec<connector::Handle> = lighting
        .iter()
        .filter(|other| **other != connector && device.heads.contains_key(other))
        .filter(|other| !lit.contains(other))
        .copied()
        .collect();

    let with_room = [lit.as_slice(), &[connector], next.as_slice()].concat();
    let alone = [lit.as_slice(), &[connector]].concat();
    [with_room, alone]
        .iter()
        .find_map(|wanted| {
            crtc_pool::assign(&device.drm, wanted, &pinned, &device.leased_crtcs)
                .inspect_err(|err| tracing::debug!(%err, "CRTC assignment failed"))
                .ok()
        })
        .and_then(|assignment| assignment.get(&connector).copied())
}

fn device_removed(state: &mut State, node: DrmNode) {
    let was_primary = state
        .backend
        .kms()
        .is_some_and(|kms| kms.primary_node == node);
    let handle = state.common.event_loop_handle.clone();

    // Tear down every monitor on this GPU first — that path also detaches
    // the outputs from the shell.
    let connectors: Vec<connector::Handle> = state
        .backend
        .kms()
        .and_then(|kms| kms.devices.get(&node))
        .map(|device| device.heads.keys().copied().collect())
        .unwrap_or_default();
    for connector in connectors {
        surface::connector_disconnected(state, node, connector);
    }

    let Some(kms) = state.backend.kms() else {
        return;
    };
    let Some(mut device) = kms.devices.remove(&node) else {
        return;
    };

    let (pending_release, attached) = device.renderer.detach_for_removal();
    if let Some(token) = pending_release {
        handle.remove(token);
    }
    if attached {
        renderer::detach(kms, device.render_node);
    }
    handle.remove(device.drm_token);
    let device_fd = device.drm.device_fd().device_fd();
    drop(device);
    if was_primary {
        // All events run on one loop, so no new render can begin until the
        // replacement and every dependent global are ready.
        state.capture.renderer_lost();
        if let Err(err) = recover_primary(state) {
            tracing::error!(%node, %err, "cannot migrate the compositor, requesting session restart");
            state.common.end_session(Exit::RestartSession);
        }
    }
    let Some(kms) = state.backend.kms() else {
        return;
    };
    // libseat keeps the device open until it is closed through the session.
    match TryInto::<std::os::fd::OwnedFd>::try_into(device_fd) {
        Ok(fd) => {
            if let Err(err) = kms.session.close(fd) {
                tracing::warn!(?err, %node, "failed to close the GPU through the session");
            }
        }
        Err(_) => tracing::warn!(%node, "the GPU stays open: its file descriptor is still in use"),
    }
    kms.rename_heads_that_are_off();
    tracing::info!(%node, "GPU removed");
    state.refresh_output_heads();
}

fn recover_primary(state: &mut State) -> anyhow::Result<()> {
    select_primary(state)?;
    let kms = state.backend.kms().context("KMS unavailable")?;
    let primary = kms.primary_render_node;
    let formats = kms
        .registry
        .formats(primary)
        .context("no primary formats")?
        .clone();
    let feedback = DmabufFeedbackBuilder::new(primary.dev_id(), formats).build()?;
    let global = kms.dmabuf_global.as_ref().context("no DMA-BUF global")?;
    anyhow::ensure!(
        kms.dmabuf_feedback.is_some(),
        "legacy DMA-BUF global cannot change formats"
    );
    state
        .wayland
        .dmabuf_state
        .set_default_feedback(global, &feedback);
    kms.dmabuf_feedback = Some(feedback);
    if let Some(sync) = &mut state.wayland.drm_syncobj_state {
        sync.update_device(kms.devices[&kms.primary_node].drm.device_fd().clone());
    }
    for device in kms.devices.values_mut() {
        for surface in device.surfaces.values_mut() {
            surface.change_primary(primary, &kms.registry)?;
        }
    }
    state.configure_capture_sync();
    tracing::info!(%primary,"compositor migrated to a surviving GPU");
    Ok(())
}

/// Advertises explicit sync when the primary GPU can wait on timeline points.
/// Syncobjs are shareable across devices, so one global serves clients
/// rendering on any GPU.
fn init_syncobj(state: &mut State) {
    let display = state.common.display_handle.clone();
    let State {
        backend, wayland, ..
    } = state;
    let Some(kms) = backend.kms() else {
        return;
    };
    let Some(fd) = kms
        .devices
        .get(&kms.primary_node)
        .map(|device| device.drm.device_fd().clone())
    else {
        return;
    };
    if !supports_syncobj_eventfd(&fd) {
        tracing::info!("the primary GPU cannot wait on syncobj timelines; no explicit sync");
        return;
    }
    wayland.drm_syncobj_state = Some(DrmSyncobjState::new::<State>(&display, fd));
    tracing::info!("explicit sync enabled");
}

/// Advertises the primary GPU's formats to clients, preferring v4 feedback.
///
/// Same fallback ladder as the winit backend, but the target device comes
/// from the primary render node rather than an EGL query — on KMS we already
/// know exactly which GPU compositing happens on.
fn init_dmabuf(state: &mut State) -> anyhow::Result<()> {
    let display = state.common.display_handle.clone();
    let State {
        backend, wayland, ..
    } = state;
    let Some(kms) = backend.kms() else {
        return Ok(());
    };

    let formats = kms
        .primary_renderer()
        .map_err(|err| anyhow::anyhow!("no renderer for the primary GPU: {err}"))?
        .dmabuf_formats();

    let feedback = DmabufFeedbackBuilder::new(kms.primary_render_node.dev_id(), formats.clone())
        .build()
        .ok();

    match feedback {
        Some(feedback) => {
            let global = wayland
                .dmabuf_state
                .create_global_with_default_feedback::<State>(&display, &feedback);
            kms.dmabuf_global = Some(global);
            kms.dmabuf_feedback = Some(feedback);
        }
        None => {
            tracing::warn!("failed to build dmabuf feedback, falling back to dmabuf v3");
            let global = wayland
                .dmabuf_state
                .create_global::<State>(&display, formats);
            kms.dmabuf_global = Some(global);
        }
    }
    Ok(())
}
