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

/// Where an output is in its redraw cycle. See the module docs for the map.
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
        assert!(!super::RedrawState::Queued.awaiting_flip());
        assert!(!super::RedrawState::Idle.awaiting_flip());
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
