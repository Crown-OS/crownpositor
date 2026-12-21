use std::time::Duration;

use super::gestures::{Axis, Fingers, GestureState};
use crate::shell::Shell;

/// Unaccelerated travel for one page or a full overview gesture.
pub(super) const SWIPE_DISTANCE: f64 = 500.0;
pub(super) const OVERVIEW_DISTANCE: f64 = 320.0;

pub(crate) fn cancel_preview(shell: &mut Shell, axis: Axis) {
    match axis {
        Axis::Horizontal => shell.cancel_workspace_swipe(),
        Axis::Vertical => {
            shell.release_overview(true, 0.0);
        }
    }
}

/// Returns whether the gesture changed anything on screen.
pub(crate) fn update(
    shell: &mut Shell,
    gesture: &mut GestureState,
    delta: (f64, f64),
    at: Duration,
) -> bool {
    let previous = gesture.preview();
    let locked = gesture.update(delta, at);
    let current = locked.or_else(|| gesture.preview());
    let changed = previous.filter(|old| current.is_none_or(|new| old.axis != new.axis));
    if let Some(old) = changed {
        cancel_preview(shell, old.axis);
    }
    let Some(update) = current.filter(|update| update.fingers == Fingers::Three) else {
        return changed.is_some();
    };

    // A preview must not catch a settling animation and change the origin
    // from which a later release picks its destination.
    if locked.is_none()
        && shell.shown_monitors().any(|monitor| match update.axis {
            Axis::Horizontal => monitor.is_switching() && !monitor.is_swiping(),
            Axis::Vertical => {
                let overview = monitor.spacecontrol().overview();
                overview.is_active() && !overview.is_dragging()
            }
        })
    {
        return changed.is_some();
    }

    match update.axis {
        Axis::Horizontal => {
            if !shell.is_swiping_workspaces() {
                shell.begin_workspace_swipe();
            }
            shell.update_workspace_swipe(update.delta / SWIPE_DISTANCE);
        }
        Axis::Vertical => shell.drive_overview(-update.delta / OVERVIEW_DISTANCE),
    }
    true
}
