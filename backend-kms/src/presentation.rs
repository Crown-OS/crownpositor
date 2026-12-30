//! What `wp_presentation` tells a client about a frame that a vblank showed.

use std::time::Duration;

use smithay::{
    reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback::Kind,
    wayland::presentation::Refresh,
};

/// With adaptive sync the interval is the shortest one, not a promise.
pub fn refresh(interval: Option<Duration>, adaptive_sync: bool) -> Refresh {
    match interval {
        Some(interval) if adaptive_sync => Refresh::Variable(interval),
        Some(interval) => Refresh::Fixed(interval),
        None => Refresh::Unknown,
    }
}

/// A driver can confirm a flip and not say when it was. The time is then
/// from the compositor, so it does not come from a hardware clock.
pub fn vblank_flags(driver_gave_time: bool) -> Kind {
    let confirmed = Kind::Vsync | Kind::HwCompletion;
    if driver_gave_time {
        confirmed | Kind::HwClock
    } else {
        confirmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTERVAL: Duration = Duration::from_nanos(6_944_444);

    #[test]
    fn adaptive_sync_reports_a_variable_refresh() {
        assert_eq!(refresh(Some(INTERVAL), true), Refresh::Variable(INTERVAL));
        assert_eq!(refresh(Some(INTERVAL), false), Refresh::Fixed(INTERVAL));
        assert_eq!(refresh(None, true), Refresh::Unknown);
    }

    #[test]
    fn only_a_driver_time_counts_as_a_hardware_clock() {
        assert!(vblank_flags(true).contains(Kind::HwClock));
        assert!(!vblank_flags(false).contains(Kind::HwClock));
        assert!(vblank_flags(false).contains(Kind::HwCompletion));
    }
}
