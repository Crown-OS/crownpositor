//! Locking after `lock.idle_lock_after_secs` without input, unless something
//! on screen inhibits idling — a video playing, a presentation.

use std::time::{Duration, Instant};

use calloop::{
    RegistrationToken,
    timer::{TimeoutAction, Timer},
};

use crate::state::{State, lock_screen::LockReason};

/// No input for this long makes the session idle for the context clients.
const SESSION_IDLE_AFTER: Duration = Duration::from_secs(120);

pub struct IdleLock {
    /// When the idle-lock delay started: the last input, or the last time the
    /// delay ran out while something inhibited idle.
    last_activity: Instant,
    /// The last input from the user, for the session idle state.
    last_input: Instant,
    timer: Option<RegistrationToken>,
}

impl Default for IdleLock {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            last_activity: now,
            last_input: now,
            timer: None,
        }
    }
}

impl IdleLock {
    fn note_input(&mut self, now: Instant) {
        self.last_activity = now;
        self.last_input = now;
    }

    /// The idle-lock delay starts again without input, as while a video plays.
    fn restart_lock_delay(&mut self, now: Instant) {
        self.last_activity = now;
    }

    fn input_idle_since(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.last_input)
    }
}

impl State {
    /// Any input from the user: the idle clock starts over. Cheap enough for
    /// every event — the timer is not touched.
    pub(crate) fn note_user_activity(&mut self) {
        self.lock.idle.note_input(Instant::now());
        let seat = self.wayland.seat.clone();
        self.wayland.idle_notifier_state.notify_activity(&seat);
    }

    /// Whether the session is idle for `crownos_context_v1`: no input for
    /// [`SESSION_IDLE_AFTER`] and nothing on screen that inhibits idle. The
    /// activity flush wakes the loop often enough to see it in time.
    pub(crate) fn is_session_idle(&mut self) -> bool {
        self.lock.idle.input_idle_since(Instant::now()) >= SESSION_IDLE_AFTER
            && !self.wayland.idle_notifier_state.is_inhibited()
    }

    pub(crate) fn schedule_idle_lock(&mut self) {
        if let Some(token) = self.lock.idle.timer.take() {
            self.common.event_loop_handle.remove(token);
        }
        let Some(after) = self.idle_lock_after() else {
            return;
        };
        if self.shell.lock_screen.is_active() {
            return;
        }
        let due = self.lock.idle.last_activity + after;
        let timer = Timer::from_duration(due.saturating_duration_since(Instant::now()));
        match self
            .common
            .event_loop_handle
            .insert_source(timer, |_, _, state| {
                state.lock.idle.timer = None;
                state.on_idle_timer();
                TimeoutAction::Drop
            }) {
            Ok(token) => self.lock.idle.timer = Some(token),
            Err(err) => tracing::warn!(%err, "idle lock timer not armed"),
        }
    }

    fn on_idle_timer(&mut self) {
        let Some(after) = self.idle_lock_after() else {
            return;
        };
        let idle = self.lock.idle.last_activity.elapsed() >= after;
        let inhibited = self.wayland.idle_notifier_state.is_inhibited();
        if idle && !inhibited {
            self.lock_screen(LockReason::Idle);
        } else if inhibited {
            self.lock.idle.restart_lock_delay(Instant::now());
        }
        self.schedule_idle_lock();
    }

    fn idle_lock_after(&self) -> Option<Duration> {
        let seconds = self.lock.scene.current().config.idle_lock_after_secs;
        (seconds > 0).then(|| Duration::from_secs(seconds.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restarted_lock_delay_is_not_input() {
        let start = Instant::now();
        let mut idle = IdleLock::default();
        idle.note_input(start);
        idle.restart_lock_delay(start + Duration::from_secs(300));
        let later = start + Duration::from_secs(301);
        assert_eq!(idle.input_idle_since(later), Duration::from_secs(301));
    }

    #[test]
    fn input_starts_both_clocks_again() {
        let start = Instant::now();
        let mut idle = IdleLock::default();
        idle.note_input(start + Duration::from_secs(10));
        assert_eq!(idle.last_activity, start + Duration::from_secs(10));
        assert_eq!(
            idle.input_idle_since(start + Duration::from_secs(12)),
            Duration::from_secs(2)
        );
    }
}
