//! Which GPU composites every output.
//!
//! The order is: the GPU that `CROWN_RENDER_DEVICE` names, the GPU of a
//! connected built-in panel, the GPU with the most connected monitors, and
//! then the boot GPU. A laptop then composites on the GPU of its panel, and a
//! desktop on the GPU that its monitors use, so that fewer frames are copied
//! from one GPU to another.

use std::{
    io,
    path::{Path, PathBuf},
};

use smithay::backend::{
    drm::{DrmNode, NodeType},
    udev,
};

const OVERRIDE_VARIABLE: &str = "CROWN_RENDER_DEVICE";
const INTERNAL_PANEL_INTERFACES: [&str; 3] = ["eDP", "LVDS", "DSI"];

/// What the choice looks at for one GPU.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GpuCandidate {
    pub path: PathBuf,
    /// `CROWN_RENDER_DEVICE` names this GPU.
    pub named: bool,
    /// A connected built-in panel uses this GPU.
    pub drives_internal_panel: bool,
    pub connected_monitors: usize,
    /// The firmware started on this GPU (`boot_vga`).
    pub boot: bool,
}

/// The GPU to composite on, from the GPUs of `seat`.
pub fn primary_gpu(seat: &str) -> io::Result<Option<PathBuf>> {
    let named = std::env::var_os(OVERRIDE_VARIABLE).and_then(|path| card_node(Path::new(&path)));
    let boot = udev::primary_gpu(seat)?;
    let candidates: Vec<GpuCandidate> = udev::all_gpus(seat)?
        .into_iter()
        .map(|path| {
            let (drives_internal_panel, connected_monitors) = connected_connectors(&path);
            GpuCandidate {
                named: named.is_some() && card_node(&path) == named,
                drives_internal_panel,
                connected_monitors,
                boot: boot.as_ref() == Some(&path),
                path,
            }
        })
        .collect();
    if named.is_some() && !candidates.iter().any(|candidate| candidate.named) {
        tracing::warn!("{OVERRIDE_VARIABLE} names no GPU of this seat; it is ignored");
    }
    Ok(choose(&candidates).map(|candidate| candidate.path.clone()))
}

/// The node the compositing GPU `card` renders on. That is its own render
/// node, except on a system on chip whose display controller has no renderer
/// and whose GPU has no display (Apple silicon: apple-drm drives the panel,
/// the GPU has only a render node). There it renders on the GPU's render node,
/// because the display controller itself cannot render. Every other card,
/// a firmware framebuffer included, keeps rendering as before.
pub fn render_node(card: DrmNode, seat: &str) -> DrmNode {
    let own = |node: DrmNode| node.node_with_type(NodeType::Render).and_then(Result::ok);
    let others: Vec<(Option<DrmNode>, bool)> = udev::all_gpus(seat)
        .unwrap_or_default()
        .iter()
        .filter_map(|path| DrmNode::from_path(path).ok())
        .filter(|node| *node != card)
        .map(|node| (own(node), has_connectors(node)))
        .collect();
    let chosen = render_node_of(own(card), is_firmware_framebuffer(card), &others);
    match chosen {
        Some(render) if own(card).is_none() => {
            tracing::info!(%card, %render, "the display controller has no renderer; rendering on the GPU");
            render
        }
        Some(render) => render,
        None => card,
    }
}

/// The choice behind [`render_node`]: the card's own render node, else the
/// render node of a GPU with no display connectors, unless the card is a
/// firmware framebuffer. `None` renders on the card node itself.
fn render_node_of<T: Copy>(
    own: Option<T>,
    firmware_framebuffer: bool,
    others: &[(Option<T>, bool)],
) -> Option<T> {
    if own.is_some() || firmware_framebuffer {
        return own;
    }
    others
        .iter()
        .find_map(|&(render, has_connectors)| render.filter(|_| !has_connectors))
}

/// Whether the card has any connector, connected or not, in sysfs.
fn has_connectors(node: DrmNode) -> bool {
    let prefix = format!("card{}-", node.minor());
    std::fs::read_dir("/sys/class/drm").is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
    })
}

/// simpledrm, efidrm and vesadrm show the firmware's framebuffer until the
/// real driver takes over; they render through software, never on a GPU.
fn is_firmware_framebuffer(node: DrmNode) -> bool {
    std::fs::read_to_string(format!(
        "/sys/class/drm/card{}/device/modalias",
        node.minor()
    ))
    .is_ok_and(|alias| alias.contains("framebuffer"))
}

/// The best candidate, by the order in the module documentation.
pub fn choose(candidates: &[GpuCandidate]) -> Option<&GpuCandidate> {
    candidates.iter().max_by_key(|candidate| {
        (
            candidate.named,
            candidate.drives_internal_panel,
            candidate.connected_monitors,
            candidate.boot,
        )
    })
}

/// The card node of a card or render node path, so either names a GPU.
fn card_node(path: &Path) -> Option<DrmNode> {
    let node = DrmNode::from_path(path).ok()?;
    match node.ty() {
        NodeType::Primary => Some(node),
        _ => node.node_with_type(NodeType::Primary)?.ok(),
    }
}

/// Whether a built-in panel is connected to the GPU at `card_path`, and how
/// many monitors are connected to it, read from sysfs without opening it.
fn connected_connectors(card_path: &Path) -> (bool, usize) {
    let Some(card) = card_path.file_name().and_then(|name| name.to_str()) else {
        return (false, 0);
    };
    let prefix = format!("{card}-");
    let Ok(entries) = std::fs::read_dir("/sys/class/drm") else {
        return (false, 0);
    };
    let connected: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter_map(|name| name.strip_prefix(&prefix).map(str::to_owned))
        .filter(|connector| {
            std::fs::read_to_string(format!("/sys/class/drm/{prefix}{connector}/status"))
                .is_ok_and(|status| status.trim() == "connected")
        })
        .collect();
    let internal = connected.iter().any(|connector| {
        INTERNAL_PANEL_INTERFACES
            .iter()
            .any(|interface| connector.starts_with(interface))
    });
    (internal, connected.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gpu(path: &str) -> GpuCandidate {
        GpuCandidate {
            path: PathBuf::from(path),
            ..GpuCandidate::default()
        }
    }

    fn chosen(candidates: &[GpuCandidate]) -> Option<&str> {
        choose(candidates).and_then(|candidate| candidate.path.to_str())
    }

    #[test]
    fn a_gpu_with_its_own_render_node_renders_on_it() {
        assert_eq!(
            render_node_of(Some(128), false, &[(Some(129), false)]),
            Some(128)
        );
    }

    #[test]
    fn a_display_controller_renders_on_the_gpu_without_a_display() {
        // Apple silicon: apple-drm has connectors and no render node; the
        // GPU has a render node and no connectors.
        assert_eq!(
            render_node_of(None, false, &[(Some(128), false)]),
            Some(128)
        );
    }

    #[test]
    fn a_firmware_framebuffer_keeps_rendering_on_itself() {
        assert_eq!(render_node_of(None, true, &[(Some(128), false)]), None);
    }

    #[test]
    fn a_card_without_a_render_node_does_not_borrow_a_display_gpu() {
        assert_eq!(render_node_of(None, false, &[(Some(128), true)]), None);
        assert_eq!(render_node_of::<u32>(None, false, &[]), None);
    }

    #[test]
    fn a_laptop_composites_on_the_gpu_of_its_panel() {
        let integrated = GpuCandidate {
            drives_internal_panel: true,
            connected_monitors: 1,
            ..gpu("/dev/dri/card1")
        };
        let discrete = GpuCandidate {
            connected_monitors: 2,
            boot: true,
            ..gpu("/dev/dri/card0")
        };
        assert_eq!(chosen(&[discrete, integrated]), Some("/dev/dri/card1"));
    }

    #[test]
    fn a_desktop_composites_on_the_gpu_of_its_monitors() {
        let integrated = GpuCandidate {
            boot: true,
            ..gpu("/dev/dri/card0")
        };
        let discrete = GpuCandidate {
            connected_monitors: 2,
            ..gpu("/dev/dri/card1")
        };
        assert_eq!(chosen(&[integrated, discrete]), Some("/dev/dri/card1"));
    }

    #[test]
    fn the_boot_gpu_wins_when_nothing_else_differs() {
        let other = gpu("/dev/dri/card0");
        let boot = GpuCandidate {
            boot: true,
            ..gpu("/dev/dri/card1")
        };
        assert_eq!(chosen(&[other, boot]), Some("/dev/dri/card1"));
    }

    #[test]
    fn the_named_gpu_wins_over_every_other_reason() {
        let panel = GpuCandidate {
            drives_internal_panel: true,
            connected_monitors: 3,
            boot: true,
            ..gpu("/dev/dri/card0")
        };
        let named = GpuCandidate {
            named: true,
            ..gpu("/dev/dri/card1")
        };
        assert_eq!(chosen(&[panel, named]), Some("/dev/dri/card1"));
    }

    #[test]
    fn no_gpu_gives_no_choice() {
        assert_eq!(chosen(&[]), None);
    }
}
