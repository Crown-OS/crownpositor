//! When the timer that stands in for a missing vblank fires.

use std::time::Duration;

pub const UNKNOWN_REFRESH_INTERVAL: Duration = Duration::from_millis(16);

/// How long to wait for the vblank a frame without damage does not get.
///
/// The target can already be here: adaptive sync presents a late frame at
/// once, and a clock with no anchor yet targets now. A timer with no delay
/// would then render as fast as the CPU can loop. A `retry` of a failed frame
/// also waits a whole interval.
pub fn estimated_vblank_delay(
    target_presentation_time: Duration,
    now: Duration,
    refresh_interval: Option<Duration>,
    retry: bool,
) -> Duration {
    let interval = refresh_interval.unwrap_or(UNKNOWN_REFRESH_INTERVAL);
    let until_target = target_presentation_time.saturating_sub(now);
    if until_target.is_zero() {
        interval
    } else if retry {
        until_target.max(interval)
    } else {
        until_target
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTERVAL: Duration = Duration::from_millis(6);

    fn at(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    #[test]
    fn a_target_ahead_is_waited_for() {
        assert_eq!(
            estimated_vblank_delay(at(104), at(100), Some(INTERVAL), false),
            at(4)
        );
    }

    #[test]
    fn a_target_that_is_here_or_past_waits_a_whole_interval() {
        for now in [at(100), at(150)] {
            assert_eq!(
                estimated_vblank_delay(at(100), now, Some(INTERVAL), false),
                INTERVAL
            );
        }
        assert!(!estimated_vblank_delay(at(100), at(100), None, false).is_zero());
    }

    #[test]
    fn a_retry_waits_at_least_an_interval() {
        assert_eq!(
            estimated_vblank_delay(at(101), at(100), Some(INTERVAL), true),
            INTERVAL
        );
    }
}
