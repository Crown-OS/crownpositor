use calloop::RegistrationToken;
/// Which backend to start, chosen from the environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preference {
    /// Nested inside an existing Wayland or X11 session.
    Winit,
    /// A bare TTY: DRM/KMS outputs, libinput input, libseat session.
    Kms,
}

impl Preference {
    /// A running session means we are nested; a bare TTY means DRM. The
    /// `CROWN_BACKEND` variable overrides the heuristic (`winit` / `kms`),
    /// because "run the KMS backend nested under a session that leaks
    /// `DISPLAY`" is a real debugging situation.
    pub fn detect() -> Self {
        if let Ok(value) = std::env::var("CROWN_BACKEND") {
            match value.to_ascii_lowercase().as_str() {
                "winit" => return Self::Winit,
                "kms" | "drm" | "udev" => return Self::Kms,
                other => {
                    tracing::warn!(requested = other, "unknown CROWN_BACKEND, autodetecting");
                }
            }
        }

        let nested =
            std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some();

        if nested { Self::Winit } else { Self::Kms }
    }
}

/// Only a submitted frame can be completed by the driver. A failure needs
/// another attempt even if the scene becomes idle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderOutcome {
    Submitted,
    NoDamage,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentationEvent {
    VBlank,
    Estimated,
}

/// Where an output is in its redraw cycle.
#[derive(Debug, Default)]
pub enum RedrawState {
    /// Nothing scheduled; the next `queue_redraw` starts a frame.
    #[default]
    Idle,
    /// A frame will be rendered on the next dispatch cycle.
    Queued,
    /// A frame is in the hands of KMS; its vblank has not fired yet.
    WaitingForVBlank {
        /// Whether another frame should be queued as soon as it does.
        redraw_needed: bool,
    },
    /// Nothing was submitted (no damage); a timer stands in for the vblank.
    WaitingForEstimatedVBlank(RegistrationToken),
    /// Same, but a redraw got queued on top while waiting.
    WaitingForEstimatedVBlankAndQueued(RegistrationToken),
}

impl RedrawState {
    /// The transition every "please redraw" request takes, whatever the
    /// current state.
    #[must_use]
    pub fn queue(self) -> Self {
        match self {
            Self::Idle => Self::Queued,
            Self::WaitingForEstimatedVBlank(token) => {
                Self::WaitingForEstimatedVBlankAndQueued(token)
            }
            // Already queued.
            value @ (Self::Queued | Self::WaitingForEstimatedVBlankAndQueued(_)) => value,
            // A frame is in flight; redraw right after it lands.
            Self::WaitingForVBlank { .. } => Self::WaitingForVBlank {
                redraw_needed: true,
            },
        }
    }

    /// Consume exactly one matching completion. Stale events cannot discard
    /// a newer redraw or acknowledge a frame from a different source.
    #[must_use]
    pub fn presented(&mut self, event: PresentationEvent, needs_frame: bool) -> bool {
        let deferred = match (&*self, event) {
            (Self::WaitingForVBlank { redraw_needed }, PresentationEvent::VBlank) => *redraw_needed,
            (Self::WaitingForEstimatedVBlank(_), PresentationEvent::Estimated) => false,
            (Self::WaitingForEstimatedVBlankAndQueued(_), PresentationEvent::Estimated) => true,
            _ => return false,
        };
        *self = if deferred || needs_frame {
            Self::Queued
        } else {
            Self::Idle
        };
        true
    }

    /// Goes idle whatever was waited for. Returns the estimated vblank timer,
    /// which the caller has to remove or it would end a later frame early.
    #[must_use]
    pub fn cancel(&mut self) -> Option<RegistrationToken> {
        match std::mem::take(self) {
            Self::WaitingForEstimatedVBlank(token)
            | Self::WaitingForEstimatedVBlankAndQueued(token) => Some(token),
            Self::Idle | Self::Queued | Self::WaitingForVBlank { .. } => None,
        }
    }

    pub fn awaiting_flip(&self) -> bool {
        matches!(self, Self::WaitingForVBlank { .. })
    }

    /// Whether a render pass should run this dispatch cycle.
    pub fn is_queued(&self) -> bool {
        matches!(
            self,
            Self::Queued | Self::WaitingForEstimatedVBlankAndQueued(_)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_flip_does_not_consume_a_recovery_redraw() {
        let mut state = RedrawState::Queued;
        assert!(!state.presented(PresentationEvent::VBlank, false));
        assert!(state.is_queued());
    }

    #[test]
    fn only_a_matching_completion_releases_a_pending_frame() {
        let mut state = RedrawState::WaitingForVBlank {
            redraw_needed: false,
        }
        .queue();
        assert!(!state.presented(PresentationEvent::Estimated, true));
        assert!(state.awaiting_flip());
        assert!(state.presented(PresentationEvent::VBlank, false));
        assert!(state.is_queued());
        assert!(!state.presented(PresentationEvent::VBlank, false));
    }

    #[test]
    fn timer_preserves_deferred_work_and_retries_failed_frames() {
        let event_loop = calloop::EventLoop::<()>::try_new().unwrap();
        let token = event_loop
            .handle()
            .insert_source(calloop::timer::Timer::immediate(), |_, _, _| {
                calloop::timer::TimeoutAction::Drop
            })
            .unwrap();
        for (deferred, retry) in [(false, false), (true, false), (false, true)] {
            let mut state = RedrawState::WaitingForEstimatedVBlank(token);
            if deferred {
                state = state.queue();
            }
            assert!(!state.presented(PresentationEvent::VBlank, true));
            assert!(state.presented(PresentationEvent::Estimated, retry));
            assert_eq!(state.is_queued(), deferred || retry);
        }
    }

    #[test]
    fn cancelling_hands_back_the_timer_of_every_state_that_has_one() {
        let event_loop = calloop::EventLoop::<()>::try_new().unwrap();
        let token = event_loop
            .handle()
            .insert_source(calloop::timer::Timer::immediate(), |_, _, _| {
                calloop::timer::TimeoutAction::Drop
            })
            .unwrap();
        for (mut state, timer) in [
            (RedrawState::Idle, None),
            (RedrawState::Queued, None),
            (
                RedrawState::WaitingForVBlank {
                    redraw_needed: true,
                },
                None,
            ),
            (RedrawState::WaitingForEstimatedVBlank(token), Some(token)),
            (
                RedrawState::WaitingForEstimatedVBlankAndQueued(token),
                Some(token),
            ),
        ] {
            assert_eq!(state.cancel(), timer);
            assert!(matches!(state, RedrawState::Idle));
        }
    }

    #[test]
    fn queue_from_idle_renders() {
        assert!(matches!(RedrawState::Idle.queue(), RedrawState::Queued));
    }

    #[test]
    fn queue_is_idempotent() {
        assert!(matches!(RedrawState::Queued.queue(), RedrawState::Queued));
    }

    #[test]
    fn queue_while_a_frame_is_in_flight_defers_to_the_vblank() {
        // No double-render: the request rides the pending frame's vblank.
        assert!(matches!(
            RedrawState::WaitingForVBlank {
                redraw_needed: false
            }
            .queue(),
            RedrawState::WaitingForVBlank {
                redraw_needed: true
            }
        ));
    }

    #[test]
    fn queued_states_report_queued() {
        assert!(RedrawState::Queued.is_queued());
        assert!(!RedrawState::Idle.is_queued());
        assert!(
            !RedrawState::WaitingForVBlank {
                redraw_needed: true
            }
            .is_queued(),
            "a deferred redraw must wait for its vblank, not render now"
        );
    }
}
