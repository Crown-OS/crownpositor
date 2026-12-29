//! An idle output gets no more refreshes. A hidden client waiting for a
//! throttled frame callback cannot commit again to schedule the next one.

use std::cell::Cell;

use calloop::timer::{TimeoutAction, Timer};
use smithay::{desktop::utils::surface_primary_scanout_output, output::Output};

use super::{OCCLUDED_FRAME_THROTTLE, callbacks_waiting, for_each_surface};
use crate::state::{CommonState, State};

#[derive(Default)]
struct Scheduled(Cell<bool>);

fn scheduled(output: &Output) -> &Cell<bool> {
    &output.user_data().get_or_insert(Scheduled::default).0
}

pub(super) fn schedule(common: &CommonState, output: &Output) {
    if scheduled(output).replace(true) {
        return;
    }
    let pending = output.downgrade();
    let timer = Timer::from_duration(OCCLUDED_FRAME_THROTTLE);
    let result = common
        .event_loop_handle
        .insert_source(timer, move |_, _, state| {
            if let Some(output) = pending.upgrade() {
                scheduled(&output).set(false);
                if state.backend.is_presenting(&output) && still_waiting(state, &output) {
                    state.backend.queue_redraw(Some(&output));
                }
            }
            TimeoutAction::Drop
        });
    if let Err(error) = result {
        scheduled(output).set(false);
        tracing::warn!(%error, "failed to schedule hidden frame callbacks");
    }
}

fn still_waiting(state: &State, output: &Output) -> bool {
    let mut waiting = false;
    for_each_surface(
        &state.shell,
        output,
        &state.input.cursor,
        |surface, data| {
            waiting |=
                callbacks_waiting(data) && surface_primary_scanout_output(surface, data).is_none();
        },
    );
    waiting
}
