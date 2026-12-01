//! Which cause a focus or workspace change keeps when code that may switch runs.

use super::Cause;

/// The cause after a run: the cause that the run recorded itself, else `own` when the run
/// switched. A run that did not switch keeps the `earlier` cause of this iteration.
pub(super) fn after_run(
    earlier: Option<Cause>,
    recorded: Option<Cause>,
    own: Cause,
    switched: bool,
) -> Option<Cause> {
    if switched {
        recorded.or(Some(own))
    } else {
        earlier
    }
}

#[cfg(test)]
mod tests {
    use protocols::crownos_context::InteractionOrigin;

    use super::*;
    use crate::state::interactions::SwitchMethod;

    const USER_KEYBIND: Cause = Cause {
        method: SwitchMethod::Keybind,
        origin: InteractionOrigin::User,
    };
    const CLIENT_KEYBIND: Cause = Cause {
        method: SwitchMethod::Keybind,
        origin: InteractionOrigin::Client,
    };
    const CLIENT_CONTROL: Cause = Cause {
        method: SwitchMethod::WindowControl,
        origin: InteractionOrigin::Client,
    };

    #[test]
    fn a_run_that_does_not_switch_keeps_the_earlier_cause() {
        assert_eq!(
            after_run(Some(USER_KEYBIND), None, CLIENT_KEYBIND, false),
            Some(USER_KEYBIND)
        );
        assert_eq!(after_run(None, None, CLIENT_KEYBIND, false), None);
    }

    #[test]
    fn a_run_that_switches_is_the_cause() {
        assert_eq!(
            after_run(Some(USER_KEYBIND), None, CLIENT_KEYBIND, true),
            Some(CLIENT_KEYBIND)
        );
    }

    #[test]
    fn a_cause_that_the_run_records_itself_wins() {
        assert_eq!(
            after_run(
                Some(USER_KEYBIND),
                Some(CLIENT_CONTROL),
                CLIENT_KEYBIND,
                true
            ),
            Some(CLIENT_CONTROL)
        );
    }
}
