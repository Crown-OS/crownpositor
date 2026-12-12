pub mod lifecycle;
pub mod primary_gpu;
pub mod registry;
pub mod vulkan;
use smithay::backend::{
    allocator::{
        Allocator, Fourcc, Modifier,
        dmabuf::{AnyError, Dmabuf, DmabufAllocator},
        gbm::{GbmAllocator, GbmDevice},
        vulkan::VulkanAllocator,
    },
    drm::{
        DrmDeviceFd, DrmNode,
        exporter::{ExportBuffer, ExportFramebuffer},
        gbm::{
            Error as GbmFramebufferError, GbmFramebuffer, framebuffer_from_dmabuf,
            framebuffer_from_wayland_buffer,
        },
    },
    renderer::{
        gles::GlesRenderer,
        multigpu::{GpuManager, MultiRenderer, gbm::GbmGlesBackend},
    },
};

/// The GLES-over-GBM graphics stack every GPU gets on the KMS backend.
pub type GbmGlesApi = GbmGlesBackend<GlesRenderer, DrmDeviceFd>;
/// The renderer the KMS backend hands to the generic element builder: it
/// composites on one GPU and can copy client buffers across from any other.
pub type KmsRenderer<'render> = MultiRenderer<'render, 'render, GbmGlesApi, GbmGlesApi>;
/// The manager that owns every GPU's GLES context.
pub type KmsGpuManager = GpuManager<GbmGlesApi>;

/// Which graphics API allocates the frames we scan out.
///
/// Selected once at startup from `CROWN_RENDER_API`; there is no live
/// switching, because re-allocating every surface's swapchain mid-session
/// buys nothing over a restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GraphicsApi {
    /// GBM-allocated buffers, GLES3 rendering through EGL. The default: it is
    /// the path every driver stack has burned in.
    #[default]
    EglGles3,
    /// Vulkan-allocated buffers (exported as dmabufs), GLES3 rendering. Useful
    /// where GBM allocation is the buggy half of a driver, and the stepping
    /// stone to a full Vulkan renderer.
    Vulkan,
}

impl GraphicsApi {
    /// Reads `CROWN_RENDER_API` (`egl` / `gles` or `vulkan`). Anything else —
    /// including unset — picks the default and says so, because silently
    /// ignoring a typo in a tuning knob wastes an afternoon.
    pub fn detect() -> Self {
        match std::env::var("CROWN_RENDER_API") {
            Ok(value) => match value.to_ascii_lowercase().as_str() {
                "egl" | "gles" | "gles3" => Self::EglGles3,
                "vulkan" | "vk" => Self::Vulkan,
                other => {
                    tracing::warn!(
                        requested = other,
                        "unknown CROWN_RENDER_API, falling back to EGL/GLES3"
                    );
                    Self::EglGles3
                }
            },
            Err(_) => Self::EglGles3,
        }
    }
}

/// Errors from bringing a rendering context up. `thiserror` because callers
/// (backend init, device hotplug) match on these to decide between "fall back"
/// and "fail the whole backend".
#[derive(Debug, thiserror::Error)]
pub enum RenderInitError {
    #[error("failed to create the EGL/GLES3 context: {0}")]
    EglContext(String),
    #[error("no Vulkan physical device matches DRM node {node}")]
    NoVulkanDevice { node: String },
    #[error("failed to create the Vulkan instance: {0}")]
    VulkanInstance(String),
    #[error("failed to create the Vulkan allocator: {0}")]
    VulkanAllocator(String),
    #[error("shader compilation failed: {0}")]
    Shader(String),
}

/// The scanout-buffer allocator, unified to `Buffer = Dmabuf`.
///
/// A closed enum rather than `Box<dyn Allocator>` for the same reason
/// [`BackendState`] is one: there are exactly two, the render path wants a
/// concrete type, and a trait object would only launder that through `dyn`.
///
/// [`BackendState`]: crate::state::BackendState
#[derive(Debug)]
pub enum CrownAllocator {
    Gbm(DmabufAllocator<GbmAllocator<DrmDeviceFd>>),
    Vulkan(DmabufAllocator<VulkanAllocator>),
}

impl CrownAllocator {
    pub fn api(&self) -> GraphicsApi {
        match self {
            Self::Gbm(_) => GraphicsApi::EglGles3,
            Self::Vulkan(_) => GraphicsApi::Vulkan,
        }
    }
}

impl Allocator for CrownAllocator {
    type Buffer = Dmabuf;
    type Error = AnyError;

    fn create_buffer(
        &mut self,
        width: u32,
        height: u32,
        fourcc: Fourcc,
        modifiers: &[Modifier],
    ) -> Result<Self::Buffer, Self::Error> {
        match self {
            Self::Gbm(gbm) => gbm.create_buffer(width, height, fourcc, modifiers),
            Self::Vulkan(vulkan) => vulkan.create_buffer(width, height, fourcc, modifiers),
        }
    }
}

/// Turns the dmabufs [`CrownAllocator`] produces into DRM framebuffers.
///
/// Smithay 0.7 only ships a `GbmBuffer` exporter, but unifying the two
/// allocation APIs means the swapchain speaks `Dmabuf` — so this is the
/// missing `ExportFramebuffer<Dmabuf>`: swapchain buffers are re-imported
/// through GBM and attached with `ADDFB2`, and client buffers are offered for
/// direct scanout unless they are known to live on another GPU.
#[derive(Debug)]
pub struct DmabufExporter {
    gbm: GbmDevice<DrmDeviceFd>,
    /// The render node clients allocate on. A dmabuf known to come from any
    /// other device cannot be scanned out here without a copy, so it is
    /// refused and takes the composition path instead.
    import_node: Option<DrmNode>,
    /// `CROWN_DIRECT_SCANOUT=0` turns client scanout off, for drivers that
    /// accept a buffer and then show garbage.
    client_scanout: bool,
}

impl DmabufExporter {
    pub fn new(gbm: GbmDevice<DrmDeviceFd>, import_node: Option<DrmNode>) -> Self {
        let client_scanout =
            std::env::var_os("CROWN_DIRECT_SCANOUT").is_none_or(|value| value != "0");
        Self {
            gbm,
            import_node,
            client_scanout,
        }
    }
}

/// Whether a client buffer from `buffer_node` may be tried on a plane of the
/// GPU that renders on `import_node`.
///
/// Most clients never say which device they allocated on, so an unknown node
/// is tried: `ADDFB2` and the atomic test commit reject what does not fit, and
/// the rejection is remembered per element.
fn accepts_client_node(buffer_node: Option<DrmNode>, import_node: Option<DrmNode>) -> bool {
    buffer_node.is_none_or(|node| Some(node) == import_node)
}

impl ExportFramebuffer<Dmabuf> for DmabufExporter {
    type Framebuffer = GbmFramebuffer;
    type Error = GbmFramebufferError;

    fn add_framebuffer(
        &self,
        drm: &DrmDeviceFd,
        buffer: ExportBuffer<'_, Dmabuf>,
        use_opaque: bool,
    ) -> Result<Option<Self::Framebuffer>, Self::Error> {
        match buffer {
            ExportBuffer::Wayland(wl_buffer) => {
                framebuffer_from_wayland_buffer(drm, &self.gbm, wl_buffer, use_opaque)
            }
            ExportBuffer::Allocator(dmabuf) => {
                framebuffer_from_dmabuf(drm, &self.gbm, dmabuf, use_opaque, true).map(Some)
            }
        }
    }

    fn can_add_framebuffer(&self, buffer: &ExportBuffer<'_, Dmabuf>) -> bool {
        match buffer {
            ExportBuffer::Wayland(wl_buffer) => {
                self.client_scanout
                    && smithay::wayland::dmabuf::get_dmabuf(wl_buffer)
                        .is_ok_and(|dmabuf| accepts_client_node(dmabuf.node(), self.import_node))
            }
            // Swapchain buffers were allocated for exactly this.
            ExportBuffer::Allocator(_) => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn client_buffers_from_an_unknown_device_are_tried() {
        assert!(accepts_client_node(None, None));
    }

    #[test]
    fn api_detection_defaults_to_egl() {
        // Not touching the real environment (tests run in parallel); the
        // default path is the one every CI machine exercises.
        assert_eq!(GraphicsApi::default(), GraphicsApi::EglGles3);
    }
}
pub mod route;
