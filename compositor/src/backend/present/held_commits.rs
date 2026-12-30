//! A `wp_commit_timer_v1` commit can be due many refreshes from now. The
//! frames until then would show nothing new, so the output sleeps instead.

use std::{cell::Cell, time::Duration};

use calloop::{
    RegistrationToken,
    timer::{TimeoutAction, Timer},
};
use smithay::{
    output::Output,
    utils::{Clock, Monotonic},
};

use crate::state::{CommonState, State};

struct Wake {
    at: Duration,
    timer: RegistrationToken,
}

#[derive(Default)]
struct NextWake(Cell<Option<Wake>>);

fn next_wake(output: &Output) -> &Cell<Option<Wake>> {
    &output.user_data().get_or_insert(NextWake::default).0
}

/// When to draw again for a commit due at `due`, if that is later than the
/// refresh after the one at `shown_at`. One refresh is left to draw in.
fn wake_time(due: Duration, shown_at: Duration, interval: Duration) -> Option<Duration> {
    let wake_at = due.saturating_sub(interval);
    (wake_at > shown_at).then_some(wake_at)
}

/// Plans the frame that shows a commit due at `due`. Returns whether the
/// output has to draw its next refresh too, because the commit is that close.
pub(super) fn draw_on_time(
    common: &CommonState,
    output: &Output,
    due: Duration,
    shown_at: Duration,
    interval: Duration,
) -> bool {
    let Some(wake_at) = wake_time(due, shown_at, interval) else {
        return true;
    };
    let planned = next_wake(output);
    if let Some(wake) = planned.take() {
        if wake.at <= wake_at {
            planned.set(Some(wake));
            return false;
        }
        common.event_loop_handle.remove(wake.timer);
    }

    let now: Duration = Clock::<Monotonic>::new().now().into();
    let sleeping = output.downgrade();
    let timer = Timer::from_duration(wake_at.saturating_sub(now));
    let result = common
        .event_loop_handle
        .insert_source(timer, move |_, _, state: &mut State| {
            if let Some(output) = sleeping.upgrade() {
                next_wake(&output).take();
                if state.backend.is_presenting(&output) {
                    state.backend.queue_redraw(Some(&output));
                }
                state.wake_compositor_outputs(Some(&output));
            }
            TimeoutAction::Drop
        });
    match result {
        Ok(timer) => {
            planned.set(Some(Wake { at: wake_at, timer }));
            false
        }
        Err(error) => {
            tracing::warn!(%error, "failed to schedule a held commit");
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REFRESH: Duration = Duration::from_millis(16);

    fn at(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    #[test]
    fn a_commit_far_away_leaves_one_refresh_to_draw_in() {
        assert_eq!(wake_time(at(5_000), at(100), REFRESH), Some(at(4_984)));
    }

    #[test]
    fn a_commit_due_at_the_next_refresh_keeps_the_output_drawing() {
        assert_eq!(wake_time(at(116), at(100), REFRESH), None);
        assert_eq!(wake_time(at(110), at(100), REFRESH), None);
        assert_eq!(wake_time(at(90), at(100), REFRESH), None);
    }

    #[test]
    fn a_time_that_never_comes_does_not_overflow() {
        assert!(wake_time(Duration::MAX, at(100), REFRESH).is_some());
    }
}
