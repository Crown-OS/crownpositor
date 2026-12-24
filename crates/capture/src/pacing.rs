//! The two bits of arithmetic a capture session is paced by: how old a slot's
//! contents are, and when the frame-rate cap next allows a frame.

use std::time::Duration;

use protocols::crownos_screencast::MAX_SLOTS;

/// Which frame each slot last received, so a render into a slot can be damage
/// tracked against what that slot actually holds rather than against the
/// previous frame.
#[derive(Debug, Default, Clone)]
pub struct SlotAges {
    frames: u64,
    last_frame: [Option<u64>; MAX_SLOTS],
}

impl SlotAges {
    /// Buffer age in the sense of `OutputDamageTracker::render_output`: 1 is
    /// "holds the previous frame", 0 is "holds nothing usable".
    pub fn age(&self, index: usize) -> usize {
        self.last_frame
            .get(index)
            .copied()
            .flatten()
            .and_then(|frame| usize::try_from(self.frames + 1 - frame).ok())
            .unwrap_or(0)
    }

    pub fn rendered(&mut self, index: usize) {
        self.frames += 1;
        if let Some(slot) = self.last_frame.get_mut(index) {
            *slot = Some(self.frames);
        }
    }

    pub fn forget(&mut self) {
        *self = Self::default();
    }
}

/// When the next frame may be produced: `None` is now.
pub fn next_frame_at(
    last_frame_at: Option<Duration>,
    interval: Option<Duration>,
    now: Duration,
) -> Option<Duration> {
    let due = last_frame_at? + interval?;
    (due > now).then_some(due)
}

/// The time a frame rendered at `now` counts as. A frame that comes less than
/// an interval late keeps the slot it was due at, so the timer and loop latency
/// of one frame does not push every later frame back.
pub fn frame_slot(
    last_frame_at: Option<Duration>,
    interval: Option<Duration>,
    now: Duration,
) -> Duration {
    last_frame_at
        .zip(interval)
        .map(|(last, interval)| (last + interval, interval))
        .filter(|(due, interval)| *due <= now && now - *due < *interval)
        .map_or(now, |(due, _)| due)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_slot_has_no_age() {
        assert_eq!(SlotAges::default().age(0), 0);
    }

    #[test]
    fn ages_follow_the_ring() {
        let mut ages = SlotAges::default();
        ages.rendered(0);
        assert_eq!(ages.age(0), 1, "slot 0 holds the previous frame");
        assert_eq!(ages.age(1), 0);

        ages.rendered(1);
        ages.rendered(2);
        assert_eq!(ages.age(0), 3);
        assert_eq!(ages.age(1), 2);
        assert_eq!(ages.age(2), 1);

        ages.forget();
        assert_eq!(ages.age(2), 0);
    }

    #[test]
    fn out_of_range_slots_are_ageless() {
        let mut ages = SlotAges::default();
        ages.rendered(MAX_SLOTS);
        assert_eq!(ages.age(MAX_SLOTS), 0);
    }

    /// Frames a session with a `cap` produces in ten seconds when its source is
    /// damaged every `source` and each render starts `latency` after it is due.
    fn frames_in_ten_seconds(
        source: Duration,
        cap: Duration,
        latency: impl Fn(u32) -> Duration,
    ) -> u32 {
        let end = Duration::from_secs(10);
        let (mut last, mut frames, mut damaged_at) = (None, 0, Duration::ZERO);
        loop {
            let due = next_frame_at(last, Some(cap), damaged_at).unwrap_or(damaged_at);
            let now = due + latency(frames);
            if now >= end {
                return frames;
            }
            last = Some(frame_slot(last, Some(cap), now));
            frames += 1;
            damaged_at = source * (now.as_nanos() / source.as_nanos() + 1) as u32;
        }
    }

    #[test]
    fn late_renders_do_not_lower_the_frame_rate() {
        let hertz = |rate: f64| Duration::from_secs_f64(1.0 / rate);
        let latency = |frame: u32| Duration::from_micros(200 + u64::from(frame * 7919 % 1100));
        for (source, cap) in [
            (60.0, 60.0),
            (59.94, 60.0),
            (144.0, 60.0),
            (144.0, 30.0),
            (165.0, 60.0),
            (60.0, 30.0),
            (240.0, 144.0),
        ] {
            let ideal = f64::min(source, cap) * 10.0;
            let kept = frames_in_ten_seconds(hertz(source), hertz(cap), latency);
            assert!(f64::from(kept) >= ideal * 0.99, "{source} at {cap}: {kept}");
            assert!(
                f64::from(kept) <= ideal * 1.01 + 1.0,
                "{source} at {cap}: {kept}"
            );
        }
    }

    #[test]
    fn a_frame_after_a_pause_starts_a_new_grid() {
        let interval = Some(Duration::from_millis(10));
        let last = Some(Duration::from_millis(100));
        let at = Duration::from_millis;
        assert_eq!(frame_slot(None, interval, at(100)), at(100));
        assert_eq!(frame_slot(last, None, at(105)), at(105));
        assert_eq!(frame_slot(last, interval, at(112)), at(110));
        assert_eq!(frame_slot(last, interval, at(120)), at(120));
        assert_eq!(frame_slot(last, interval, at(900)), at(900));
    }

    #[test]
    fn the_cap_only_delays_frames_that_come_too_soon() {
        let interval = Some(Duration::from_millis(33));
        let now = Duration::from_millis(1000);

        assert_eq!(next_frame_at(None, interval, now), None);
        assert_eq!(next_frame_at(Some(now), None, now), None);
        assert_eq!(
            next_frame_at(Some(Duration::from_millis(990)), interval, now),
            Some(Duration::from_millis(1023))
        );
        assert_eq!(
            next_frame_at(Some(Duration::from_millis(900)), interval, now),
            None
        );
    }
}
