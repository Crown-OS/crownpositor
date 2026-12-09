//! A game in front holds the performance profile.
//!
//! The signal is the one VRR already follows ([`crate::shell::gaming`]): a
//! focused window that covers its output is a game unless a rule says
//! not. While one is, power-profiles-daemon is asked to hold the
//! performance profile; with the CachyOS build of the daemon that also
//! puts the sched-ext scheduler into Gaming mode. The hold is a D-Bus
//! cookie, so it ends when the game leaves, and on its own if the
//! compositor exits. The `gaming.hold_performance_profile` config switch
//! turns the hold off.

use zbus::Connection;

use crate::{
    shell::gaming,
    state::{BackendState, State},
};

/// power-profiles-daemon's long-standing bus name; the build CachyOS
/// ships predates the `org.freedesktop.UPower.PowerProfiles` rename.
#[zbus::proxy(
    interface = "net.hadess.PowerProfiles",
    default_service = "net.hadess.PowerProfiles",
    default_path = "/net/hadess/PowerProfiles"
)]
trait PowerProfiles {
    /// Holds `profile` until the returned cookie is released or this
    /// connection drops, whichever comes first.
    fn hold_profile(&self, profile: &str, reason: &str, application_id: &str) -> zbus::Result<u32>;

    fn release_profile(&self, cookie: u32) -> zbus::Result<()>;
}

/// What the session asked of power-profiles-daemon, and where that ask
/// stands. The bus is crossed only when the answer changes.
#[derive(Default)]
pub struct PerformanceHold {
    /// The system bus connection the hold is asked on. power-profiles-daemon
    /// drops a hold as soon as its holder leaves the bus, so this connection
    /// must live as long as the hold.
    bus: Option<Connection>,
    /// The cookie of the hold the daemon confirmed, released on the way
    /// down.
    cookie: Option<u32>,
    /// The last request sent, so only changes reach the bus.
    requested: bool,
    /// A hold or release call has not landed yet; the refresh it triggers
    /// on landing catches up with whatever changed in between.
    in_flight: bool,
}

impl State {
    /// Holds the performance profile exactly while a game is in front:
    /// focused and covering its output, on the same signal VRR uses. Runs
    /// every dispatch; only a change crosses the bus.
    pub fn refresh_performance_hold(&mut self) {
        // A nested compositor shares the host's session, and the host
        // decides the profile.
        if !matches!(self.backend, BackendState::Kms(_)) {
            return;
        }
        let want = self.game_in_front();
        if want == self.performance_hold.requested || self.performance_hold.in_flight {
            return;
        }
        self.performance_hold.requested = want;
        self.performance_hold.in_flight = true;
        let cookie = self.performance_hold.cookie;
        let bus = self.performance_hold.bus.clone();
        self.common.tasks.run(
            async move {
                let bus = match bus {
                    Some(bus) => bus,
                    None => Connection::system().await?,
                };
                let profiles = PowerProfilesProxy::new(&bus).await?;
                let cookie = if want {
                    Some(
                        profiles
                            .hold_profile("performance", "A game is in front", "crownpositor")
                            .await?,
                    )
                } else {
                    if let Some(cookie) = cookie {
                        profiles.release_profile(cookie).await?;
                    }
                    None
                };
                Ok((bus, cookie))
            },
            |state, answer: zbus::Result<(Connection, Option<u32>)>| {
                state.performance_hold.in_flight = false;
                match answer {
                    Ok((bus, cookie)) => {
                        state.performance_hold.bus = Some(bus);
                        state.performance_hold.cookie = cookie;
                    }
                    // Without the daemon there is no hold; the session
                    // still runs. Not retried until the game leaves, so a
                    // missing daemon does not spam the log.
                    Err(err) => {
                        tracing::warn!(%err, "no performance hold: power-profiles-daemon unreachable")
                    }
                }
                // Whatever changed while the call was in flight is caught
                // up here.
                state.refresh_performance_hold();
            },
        );
    }

    /// A game is in front on the same signal VRR follows: the window that
    /// alone covers its monitor has the keyboard focus, and no rule opts
    /// it out. The `gaming.hold_performance_profile` switch gates the hold
    /// itself.
    fn game_in_front(&self) -> bool {
        let allowed = self
            .config
            .current
            .compositor
            .gaming
            .hold_performance_profile;
        let locked = self.shell.is_locked();
        let focused = self.shell.focused_window_id();
        self.shell
            .monitors()
            .iter()
            .filter_map(gaming::scanout_tile)
            .any(|tile| {
                hold_wanted(
                    allowed,
                    locked,
                    focused == Some(tile.id()),
                    tile.rules().vrr,
                )
            })
    }
}

/// The fullscreen window counts as a game unless a rule opts it out — the
/// same say the window gets over VRR. The config switch says whether the
/// hold happens at all.
fn hold_wanted(allowed: bool, locked: bool, focused: bool, rule: Option<bool>) -> bool {
    allowed && !locked && focused && rule.unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::hold_wanted;

    #[test]
    fn a_focused_fullscreen_window_holds_performance() {
        assert!(hold_wanted(true, false, true, None));
    }

    #[test]
    fn the_config_switch_gates_the_hold() {
        assert!(!hold_wanted(false, false, true, None));
    }

    #[test]
    fn a_rule_decides_over_the_default() {
        assert!(!hold_wanted(true, false, true, Some(false)), "opted out");
        assert!(hold_wanted(true, false, true, Some(true)), "opted in");
    }

    #[test]
    fn the_lock_drops_the_hold() {
        assert!(!hold_wanted(true, true, true, None));
    }

    #[test]
    fn a_game_that_is_not_in_front_does_not_hold() {
        assert!(
            !hold_wanted(true, false, false, None),
            "another window has the focus"
        );
    }
}
