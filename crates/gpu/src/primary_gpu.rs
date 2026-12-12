//! Select the primary for default DMA-BUF feedback, offscreen work and copies.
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

/// An override pins rendering only while that device is actually usable.
pub fn requested_device() -> Option<DrmNode> {
    std::env::var_os(OVERRIDE_VARIABLE).and_then(|path| card_node(Path::new(&path)))
}

/// Candidate primary devices on this seat, in probe order.
pub fn ranked(seat: &str) -> io::Result<Vec<PathBuf>> {
    let named = requested_device();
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
    Ok(rank(candidates))
}

fn rank(mut candidates: Vec<GpuCandidate>) -> Vec<PathBuf> {
    candidates.sort_by(|a, b| {
        priority(b)
            .cmp(&priority(a))
            .then_with(|| a.path.cmp(&b.path))
    });
    candidates
        .into_iter()
        .map(|candidate| candidate.path)
        .collect()
}

fn priority(candidate: &GpuCandidate) -> (bool, bool, usize, bool) {
    (
        candidate.named,
        candidate.drives_internal_panel,
        candidate.connected_monitors,
        candidate.boot,
    )
}

/// The best candidate, by the order in the module documentation.
pub fn choose(candidates: &[GpuCandidate]) -> Option<&GpuCandidate> {
    candidates
        .iter()
        .max_by_key(|candidate| priority(candidate))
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
    fn every_candidate_is_tried_in_priority_order_with_stable_ties() {
        let mut preferred = gpu("card2");
        preferred.named = true;
        assert_eq!(
            rank(vec![gpu("card1"), preferred, gpu("card0")]),
            ["card2", "card0", "card1"].map(PathBuf::from)
        );
    }

    #[test]
    fn no_gpu_gives_no_choice() {
        assert_eq!(chosen(&[]), None);
    }
}
