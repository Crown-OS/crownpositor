//! What a connector scan asks the compositor to do, and in which order.

use smithay::reexports::drm::control::connector;
use smithay_drm_extras::drm_scanner::DrmScanResult;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlugEvent {
    Unplugged(connector::Handle),
    Plugged(connector::Handle),
}

pub fn plug_events(scan: &DrmScanResult) -> Vec<PlugEvent> {
    let handles = |items: &[(connector::Info, _)]| -> Vec<connector::Handle> {
        items.iter().map(|(info, _)| info.handle()).collect()
    };
    in_order(
        &handles(&scan.disconnected),
        &handles(&scan.changed),
        &handles(&scan.connected),
    )
}

/// A connector that is still connected but has another mode list holds
/// another monitor, or one whose EDID came late, so it counts as replugged.
/// Everything unplugs first, which frees its CRTC for what is plugged in.
fn in_order(
    disconnected: &[connector::Handle],
    changed: &[connector::Handle],
    connected: &[connector::Handle],
) -> Vec<PlugEvent> {
    let unplugged = disconnected.iter().chain(changed).copied();
    let plugged = changed.iter().chain(connected).copied();
    unplugged
        .map(PlugEvent::Unplugged)
        .chain(plugged.map(PlugEvent::Plugged))
        .collect()
}

#[cfg(test)]
mod tests {
    use smithay::reexports::drm::control::from_u32;

    use super::*;

    fn connectors<const N: usize>(ids: [u32; N]) -> Vec<connector::Handle> {
        ids.into_iter().filter_map(from_u32).collect()
    }

    #[test]
    fn a_connector_whose_modes_changed_is_replugged() {
        let screen = connectors([1]);
        assert_eq!(
            in_order(&[], &screen, &[]),
            [
                PlugEvent::Unplugged(screen[0]),
                PlugEvent::Plugged(screen[0])
            ]
        );
    }

    #[test]
    fn everything_unplugs_before_anything_plugs_in() {
        let all = connectors([1, 2, 3]);
        assert_eq!(
            in_order(&all[..1], &all[1..2], &all[2..]),
            [
                PlugEvent::Unplugged(all[0]),
                PlugEvent::Unplugged(all[1]),
                PlugEvent::Plugged(all[1]),
                PlugEvent::Plugged(all[2]),
            ]
        );
    }

    #[test]
    fn an_unchanged_scan_asks_for_nothing() {
        assert!(in_order(&[], &[], &[]).is_empty());
    }
}
