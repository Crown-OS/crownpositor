use smithay::{
    backend::{
        allocator::dmabuf::Dmabuf,
        drm::VrrSupport,
        renderer::{ImportDma, gles::GlesRenderer},
        session::Session as _,
    },
    output::{Mode, Output},
    utils::{Logical, Point},
};

use protocols::gamma_control::GammaRamps;

use crate::{
    backend::{
        Preference,
        kms::{KmsState, head::Head, lighting, reconfigure},
        winit::WinitState,
    },
    brightness::CardNode,
    shell::output_kind::OutputKind,
    state::outputs::ResolvedHead,
};

/// A connected monitor that is switched off, as the protocol needs to see it.
///
/// A plain data copy rather than a borrow of the backend's `Head`, because the
/// caller building head snapshots already holds `&State`.
pub struct DisabledHead {
    pub name: String,
    pub identity: String,
    pub make: Option<String>,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub physical_mm: (i32, i32),
    pub modes: Vec<Mode>,
    pub preferred: Option<usize>,
    pub vrr_capable: bool,
    pub kind: OutputKind,
    /// Where it was when it was last lit, if it has been since the start.
    pub position: Option<Point<i32, Logical>>,
}

impl DisabledHead {
    fn from_head(head: &Head) -> Self {
        Self {
            name: head.name.clone(),
            identity: head.identity.as_str().to_owned(),
            make: head.edid.as_ref().map(|edid| edid.make.clone()),
            model: head.edid.as_ref().map(|edid| edid.model.clone()),
            serial: head.edid.as_ref().and_then(|edid| edid.serial.clone()),
            physical_mm: (head.physical_mm.0 as i32, head.physical_mm.1 as i32),
            modes: head.modes.iter().copied().map(Mode::from).collect(),
            preferred: head.preferred,
            vrr_capable: head.vrr_capable,
            kind: OutputKind::Physical,
            position: head.last_position,
        }
    }
}

/// Which backend is driving the session.
///
/// A closed set rather than `Box<dyn Backend>`: the render path needs each
/// backend's concrete renderer and damage tracker, and boxing would only push
/// that behind a downcast. Adding one means adding a variant and an arm to the
/// two methods below — nothing outside this file and the backend's own module
/// should ever name a variant.
pub enum BackendState {
    Unset,
    Winit(Box<WinitState>),
    Kms(Box<KmsState>),
}

impl BackendState {
    pub fn try_new() -> anyhow::Result<Self> {
        Ok(Self::Unset)
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Unset => "none",
            Self::Winit(_) => "winit",
            Self::Kms(_) => "kms",
        }
    }

    /// Which kind of session this backend runs.
    pub fn preference(&self) -> Preference {
        match self {
            Self::Winit(_) => Preference::Winit,
            Self::Unset | Self::Kms(_) => Preference::Kms,
        }
    }

    /// Schedules a frame for an output.
    ///
    /// `None` means "every output this backend drives", which for a
    /// single-output backend collapses to its one output.
    pub fn queue_redraw(&mut self, output: Option<&Output>) {
        match self {
            Self::Unset => {}
            Self::Winit(winit) => winit.queue_redraw(output),
            Self::Kms(kms) => kms.queue_redraw(output),
        }
    }

    /// Runs `work` on the GLES renderer compositing happens on, for GPU work
    /// outside a frame. `None` before a backend is up.
    pub fn with_gles<T>(&mut self, work: impl FnOnce(&mut GlesRenderer) -> T) -> Option<T> {
        match self {
            Self::Unset => None,
            Self::Winit(winit) => Some(work(winit.backend.renderer())),
            Self::Kms(kms) => kms
                .primary_renderer()
                .ok()
                .map(|mut renderer| work(renderer.as_mut())),
        }
    }

    /// Whether this backend's renderer can import a dmabuf.
    ///
    /// Lives here so `handlers/dmabuf.rs` does not have to know which renderer
    /// is in play.
    pub fn can_import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        match self {
            Self::Unset => false,
            Self::Winit(winit) => winit.backend.renderer().import_dmabuf(dmabuf, None).is_ok(),
            Self::Kms(kms) => kms.can_import_dmabuf(dmabuf),
        }
    }

    /// Hands the seat to another virtual terminal.
    ///
    /// Only the KMS backend owns a session to switch; nested backends have a
    /// host compositor sitting between them and the VT, so this is a no-op
    /// there rather than an error.
    pub fn switch_vt(&mut self, vt: i32) {
        match self {
            Self::Unset | Self::Winit(_) => {
                tracing::debug!(vt, backend = self.name(), "no session to switch VTs on");
            }
            Self::Kms(kms) => {
                if let Err(err) = kms.session.change_vt(vt) {
                    tracing::error!(%err, vt, "failed to switch VT");
                }
            }
        }
    }

    /// Whether this output could be set to `mode` right now.
    ///
    /// Asked before a configuration is accepted, so `test` can refuse a mode
    /// the connector has stopped advertising — a KVM switch or a re-read EDID
    /// changes the list under a client that was holding a stale one.
    pub fn supports_mode(&self, output: &Output, mode: Mode) -> bool {
        match self {
            // A nested window has exactly the one mode the host gave it.
            Self::Unset | Self::Winit(_) => output.current_mode() == Some(mode),
            Self::Kms(kms) => reconfigure::supports_mode(kms, output, mode),
        }
    }

    /// What the connector can do about adaptive sync.
    pub fn vrr_support(&self, output: &Output) -> VrrSupport {
        match self {
            Self::Unset | Self::Winit(_) => VrrSupport::NotSupported,
            Self::Kms(kms) => reconfigure::vrr_support(kms, output),
        }
    }

    /// Whether adaptive sync is on for this output right now.
    ///
    /// Asked when the head list is built, because `zwlr_output_head_v1` sends
    /// the *state* and a stale one makes a settings panel's toggle spring
    /// back the moment the change it just applied is re-advertised.
    pub fn vrr_enabled(&self, output: &Output) -> bool {
        match self {
            Self::Unset | Self::Winit(_) => false,
            Self::Kms(kms) => reconfigure::vrr_enabled(kms, output),
        }
    }

    /// Every head the backend knows that is *not* currently an output.
    ///
    /// A monitor the user switched off has no `Monitor` in the shell — that is
    /// the whole point — so this is the only way the protocol can still offer
    /// it, and the only way it can be switched back on.
    pub fn disabled_heads(&self) -> Vec<DisabledHead> {
        match self {
            Self::Unset => Vec::new(),
            Self::Winit(winit) => winit.disabled_heads(),
            Self::Kms(kms) => kms
                .devices
                .values()
                .flat_map(|device| device.heads.values())
                .filter(|head| !head.state.is_enabled())
                .map(DisabledHead::from_head)
                .collect(),
        }
    }

    /// Whether the GPUs can drive every head that is on once `heads` is
    /// applied. A nested window can always show its viewports.
    pub fn can_light(&self, heads: &[ResolvedHead]) -> bool {
        match self {
            Self::Unset | Self::Winit(_) => true,
            Self::Kms(kms) => lighting::can_light(kms, |name| {
                heads
                    .iter()
                    .find(|head| head.id.as_str() == name)
                    .map(|head| head.enabled)
            }),
        }
    }

    /// Turns a head on or off, by the name the protocol knows it as.
    ///
    /// `Ok(false)` means there is no such head, which is not an error: a
    /// configuration naming an output that has just been unplugged is a race,
    /// not a bug.
    pub fn set_head_enabled(
        state: &mut crate::state::State,
        name: &str,
        enabled: bool,
    ) -> anyhow::Result<bool> {
        if state.backend.winit().is_some() {
            return crate::backend::winit::set_head_enabled(state, name, enabled);
        }
        let Some(kms) = state.backend.kms() else {
            anyhow::bail!("this backend cannot enable or disable outputs");
        };

        let find = |matches: &dyn Fn(&Head) -> bool| {
            kms.devices.iter().find_map(|(node, device)| {
                device
                    .heads
                    .values()
                    .find(|head| matches(head))
                    .map(|head| (*node, head.connector, head.state.is_enabled()))
            })
        };
        let found = find(&|head| head.name == name)
            .or_else(|| find(&|head| head.identity.as_str() == name));
        let Some((node, connector, already)) = found else {
            return Ok(false);
        };
        if already == enabled {
            return Ok(true);
        }

        if enabled {
            crate::backend::kms::enable_configured_head(state, node, connector)?;
        } else {
            crate::backend::kms::surface::disable_head(state, node, connector);
        }
        Ok(true)
    }

    /// Rebuilds each lit monitor whose `deep_color` setting changed. A
    /// nested output always scans out at 8 bits, so only KMS has any.
    pub fn rebuild_deep_color_heads(state: &mut crate::state::State) {
        crate::backend::kms::deep_color::rebuild_changed_heads(state);
    }

    /// How many entries one gamma ramp has for this output.
    pub fn gamma_size(&self, output: &Output) -> Option<u32> {
        match self {
            // A nested window has no CRTC, so nothing to program.
            Self::Unset | Self::Winit(_) => None,
            Self::Kms(kms) => reconfigure::gamma_size(kms, output),
        }
    }

    /// Programs an output's gamma ramps, or restores the identity ramp.
    pub fn set_gamma(&self, output: &Output, ramps: Option<&GammaRamps>) -> bool {
        match self {
            Self::Unset | Self::Winit(_) => false,
            Self::Kms(kms) => reconfigure::set_gamma(kms, output, ramps),
        }
    }

    /// The DRM card behind `output`; `None` for nested and virtual outputs,
    /// which have no hardware of their own.
    pub fn card_node(&self, output: &Output) -> Option<CardNode> {
        match self {
            Self::Unset | Self::Winit(_) => None,
            Self::Kms(kms) => reconfigure::card_node(kms, output),
        }
    }

    /// Whether frames reach `output` now: not while its panel is off, nor
    /// while another VT owns the hardware.
    pub fn is_presenting(&self, output: &Output) -> bool {
        match self {
            Self::Unset => false,
            Self::Winit(_) => true,
            Self::Kms(kms) => reconfigure::is_presenting(kms, output),
        }
    }

    /// Whether an output's panel is powered, or `None` if it has no panel.
    pub fn output_power(&self, output: &Output) -> Option<bool> {
        match self {
            Self::Unset | Self::Winit(_) => None,
            Self::Kms(kms) => reconfigure::output_power(kms, output),
        }
    }

    /// Blanks an output's panel, or wakes it.
    pub fn set_output_power(&mut self, output: &Output, on: bool) -> bool {
        match self {
            Self::Unset | Self::Winit(_) => false,
            Self::Kms(kms) => reconfigure::set_output_power(kms, output, on),
        }
    }

    /// Sets an output's mode on the hardware.
    ///
    /// The caller must already have updated the `Output` itself: the KMS
    /// backend's `DrmCompositor` reads its render size from there, so a frame
    /// rendered between the two would be committed at the wrong size.
    pub fn set_output_mode(&mut self, output: &Output, mode: Mode) -> anyhow::Result<()> {
        match self {
            Self::Unset | Self::Winit(_) => Ok(()),
            Self::Kms(kms) => reconfigure::set_mode(kms, output, mode),
        }
    }

    /// Only `backend/winit/` should call this. Everything else goes through the
    /// methods above, so a new backend does not ripple into unrelated code.
    pub(crate) fn winit(&mut self) -> Option<&mut WinitState> {
        match self {
            Self::Winit(winit) => Some(winit),
            _ => None,
        }
    }

    /// Only `backend/kms/` should call this, for the same reason as `winit`.
    pub(crate) fn kms(&mut self) -> Option<&mut KmsState> {
        match self {
            Self::Kms(kms) => Some(kms),
            _ => None,
        }
    }
}
