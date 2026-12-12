//! A GPU's renderer, made only while one of its heads is lit.
//!
//! The DRM device of every GPU opens at once, so its connectors are known.
//! The GBM device and the EGL display of a GPU other than the primary are
//! made when one of its heads lights up, and dropped when it has had no lit
//! head for [`LINGER`], so the GPU can suspend. The primary GPU composites
//! every output and keeps its renderer for the whole session.

use std::time::Duration;

use calloop::{
    RegistrationToken,
    timer::{TimeoutAction, Timer},
};
use smithay::backend::{
    allocator::gbm::GbmDevice,
    drm::{DrmDeviceFd, DrmNode},
    renderer::ImportDma,
};

use crate::{
    backend::{
        kms::{KmsError, KmsState},
        render::{CrownRenderer, KmsGpuManager},
    },
    state::State,
};

/// Long enough that switching a monitor off and on again, or a deep colour
/// rebuild, does not tear the renderer down in between.
const LINGER: Duration = Duration::from_secs(10);

use crownpositor_gpu::lifecycle::Attach;
pub use crownpositor_gpu::lifecycle::RendererState;

/// Makes a GBM device on `fd` and the EGL display for `render_node`.
pub fn create_renderer(
    gpu_manager: &mut KmsGpuManager,
    registry: &mut crownpositor_gpu::registry::GpuRegistry,
    fd: DrmDeviceFd,
    node: DrmNode,
    render_node: DrmNode,
) -> Result<GbmDevice<DrmDeviceFd>, KmsError> {
    let gbm = GbmDevice::new(fd).map_err(|source| KmsError::Gbm {
        path: node.to_string(),
        source,
    })?;
    gpu_manager
        .as_mut()
        .add_node(render_node, gbm.clone())
        .map_err(|err| KmsError::AddNode(err, render_node))?;
    // Registration creates an EGL display. Force enumeration now to test
    // context creation and roll back a failed registration before retrying.
    match gpu_manager.single_renderer(&render_node) {
        Ok(mut renderer) => {
            registry.attach(render_node, renderer.dmabuf_formats());
            if let Err(err) = renderer.compile_shaders() {
                tracing::warn!(%node,%err,"optional effects unavailable");
            }
        }
        Err(err) => {
            let message = err.to_string();
            gpu_manager.as_mut().remove_node(&render_node);
            let _ = gpu_manager.invalidate_caches();
            return Err(KmsError::GpuManager(message));
        }
    }
    Ok(gbm)
}

impl KmsState {
    /// Makes the renderer of the GPU at `node` if it has none, and cancels
    /// a pending release through `cancel`.
    fn attach_renderer(
        &mut self,
        node: DrmNode,
        cancel: impl FnOnce(RegistrationToken),
    ) -> Result<(), KmsError> {
        let Some(device) = self.devices.get_mut(&node) else {
            return Ok(());
        };
        match device.renderer.attach() {
            Attach::Create => {}
            Attach::AlreadyAttached => return Ok(()),
            Attach::CancelRelease(token) => {
                cancel(token);
                return Ok(());
            }
        }
        let fd = device.drm.device_fd().clone();
        match create_renderer(
            &mut self.gpu_manager,
            &mut self.registry,
            fd,
            node,
            device.render_node,
        ) {
            Ok(gbm) => {
                tracing::info!(%node, render_node = %device.render_node, "renderer attached");
                device.gbm = Some(gbm);
                Ok(())
            }
            Err(err) => {
                device.renderer.failed_to_attach();
                Err(err)
            }
        }
    }
}

/// Makes the renderer a head on the GPU at `node` needs before it lights.
pub fn attach_renderer(state: &mut State, node: DrmNode) -> Result<(), KmsError> {
    let handle = state.common.event_loop_handle.clone();
    let Some(kms) = state.backend.kms() else {
        return Ok(());
    };
    kms.attach_renderer(node, |token| handle.remove(token))
}

/// Starts the release timer once the GPU at `node` has no lit head.
pub fn release_when_idle(state: &mut State, node: DrmNode) {
    let handle = state.common.event_loop_handle.clone();
    let Some(kms) = state.backend.kms() else {
        return;
    };
    let is_primary = node == kms.primary_node;
    let Some(device) = kms.devices.get_mut(&node) else {
        return;
    };
    if !device
        .renderer
        .should_release(is_primary, device.surfaces.len())
    {
        return;
    }
    let timer = Timer::from_duration(LINGER);
    match handle.insert_source(timer, move |_, _, state| {
        if state.backend.kms().is_some_and(|kms| {
            kms.devices
                .get(&node)
                .is_some_and(|device| kms.registry.has_imports(device.render_node))
        }) {
            return TimeoutAction::ToDuration(LINGER);
        }
        release_renderer(state, node);
        TimeoutAction::Drop
    }) {
        Ok(token) => device.renderer.release_after(token),
        Err(err) => tracing::warn!(%err, %node, "the renderer of this GPU stays attached"),
    }
}

fn release_renderer(state: &mut State, node: DrmNode) {
    let Some(kms) = state.backend.kms() else {
        return;
    };
    let Some(device) = kms.devices.get_mut(&node) else {
        return;
    };
    if !device.renderer.timer_fired(device.surfaces.len()) {
        return;
    }
    let render_node = device.render_node;
    device.gbm = None;
    detach(kms, render_node);
    tracing::info!(%node, "renderer released; the GPU has no lit head");
}

pub fn detach(kms: &mut KmsState, node: DrmNode) {
    kms.registry.detach(node);
    kms.gpu_manager.as_mut().remove_node(&node);
    // Forces Smithay to re-enumerate before the fd is returned to libseat.
    // This also discards cached DMA-BUF transfers involving the old node.
    if let Err(err) = kms.gpu_manager.invalidate_caches() {
        tracing::warn!(%node,%err,"GPU cache invalidation failed");
    }
}
