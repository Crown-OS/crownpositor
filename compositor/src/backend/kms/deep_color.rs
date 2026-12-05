//! 10-bit scanout, asked for per monitor with `deep_color`.
//!
//! 8-bit stays the default: 10-bit formats are the first thing broken
//! driver and panel combinations trip over, and a working desktop beats
//! deeper blacks. With `deep_color` the 10-bit formats are tried first and
//! the 8-bit ones stay behind them, so a refusal falls back instead of
//! leaving the monitor dark.

use config::{Config, OutputSetting};
use smithay::{
    backend::{allocator::Fourcc, drm::DrmNode},
    reexports::drm::control::connector,
};

use crate::utils::edid::EdidInfo;
use crate::utils::output_setting::output_setting;
use crate::{
    backend::kms::{KmsState, enable_configured_head, surface::disable_head},
    state::State,
};

const STANDARD_FORMATS: &[Fourcc] = &[Fourcc::Abgr8888, Fourcc::Argb8888];
const DEEP_FORMATS: &[Fourcc] = &[
    Fourcc::Abgr2101010,
    Fourcc::Xbgr2101010,
    Fourcc::Abgr8888,
    Fourcc::Argb8888,
];

/// The scanout formats to try, in order.
pub fn color_formats(deep: bool) -> &'static [Fourcc] {
    if deep { DEEP_FORMATS } else { STANDARD_FORMATS }
}

pub fn wants_deep_color(setting: Option<&OutputSetting>) -> bool {
    setting.and_then(|setting| setting.deep_color) == Some(true)
}

/// Whether the setting asks for HDR output, which implies 10-bit scanout.
pub fn wants_hdr(setting: Option<&OutputSetting>) -> bool {
    setting.and_then(|setting| setting.hdr) == Some(true)
}

/// The lit heads whose colour settings differ from what their surface was
/// built with. What the hardware granted plays no part, so a panel that
/// refuses 10-bit or HDR is not rebuilt on every settings edit.
fn heads_to_rebuild(kms: &KmsState, config: &Config) -> Vec<(DrmNode, connector::Handle)> {
    kms.devices
        .iter()
        .flat_map(|(node, device)| {
            device.heads.values().filter_map(move |head| {
                let surface = device.surfaces.get(&head.state.crtc()?)?;
                let setting = output_setting(config, &head.name, head.identity.as_str());
                let hdr =
                    wants_hdr(setting) && head.edid.as_ref().is_some_and(EdidInfo::supports_hdr);
                let deep_color = wants_deep_color(setting) || hdr;
                (surface.deep_color != deep_color || surface.hdr != hdr)
                    .then_some((*node, head.connector))
            })
        })
        .collect()
}

/// Rebuilds each lit head whose `deep_color` setting changed, through the
/// same disable and enable a user's "off, then on" takes.
pub fn rebuild_changed_heads(state: &mut State) {
    let Some(kms) = state.backend.kms() else {
        return;
    };
    for (node, connector) in heads_to_rebuild(kms, &state.config.current) {
        disable_head(state, node, connector);
        if let Err(err) = enable_configured_head(state, node, connector) {
            tracing::error!(%err, %node, "failed to bring a monitor back at its new colour depth");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_colour_tries_ten_bits_first_and_keeps_eight_bits_behind() {
        let deep = color_formats(true);
        assert_eq!(&deep[..2], [Fourcc::Abgr2101010, Fourcc::Xbgr2101010]);
        assert_eq!(&deep[2..], color_formats(false));
    }

    #[test]
    fn only_an_explicit_choice_asks_for_deep_colour() {
        let chosen = |deep_color| OutputSetting {
            deep_color,
            ..OutputSetting::default()
        };
        assert!(wants_deep_color(Some(&chosen(Some(true)))));
        assert!(!wants_deep_color(Some(&chosen(Some(false)))));
        assert!(!wants_deep_color(Some(&chosen(None))));
        assert!(!wants_deep_color(None));
    }

    #[test]
    fn only_an_explicit_choice_asks_for_hdr() {
        let chosen = |hdr| OutputSetting {
            hdr,
            ..OutputSetting::default()
        };
        assert!(wants_hdr(Some(&chosen(Some(true)))));
        assert!(!wants_hdr(Some(&chosen(Some(false)))));
        assert!(!wants_hdr(Some(&chosen(None))));
        assert!(!wants_hdr(None));
    }
}
