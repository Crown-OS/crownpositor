//! What the built-in lock lets go of.

use anyhow::{Context, ensure};
use protocols::crownos_input::{ButtonState, InjectedEvent, InjectedFrame};

use super::LockReason;
use crate::state::{State, test_session::in_a_session};

const FRAME_SECONDS: f32 = 1.0 / 60.0;
const LEFT_BUTTON: u32 = 0x110;
const RIGHT_BUTTON: u32 = 0x111;

fn press(state: &mut State, button: u32, button_state: ButtonState) {
    state.apply_injected_frame(InjectedFrame {
        events: vec![InjectedEvent::Button {
            button,
            state: button_state,
        }],
        time_usec: 1,
    });
}

#[test]
fn a_swipe_that_the_lock_interrupts_goes_back() -> anyhow::Result<()> {
    in_a_session(|state| {
        let monitor = state.shell.focused_monitor().context("no monitor")?.id();
        state.shell.ensure_workspace(monitor, 1);
        state.shell.begin_workspace_swipe();
        state.shell.update_workspace_swipe(-0.3);
        ensure!(state.shell.is_swiping_workspaces());

        state.lock_screen(LockReason::Requested);

        ensure!(
            !state.shell.is_swiping_workspaces(),
            "the fingers still hold the workspaces"
        );
        for monitor in state.shell.monitors_mut() {
            for _ in 0..600 {
                monitor.switch_mut().step(FRAME_SECONDS);
            }
        }
        let monitor = state.shell.focused_monitor().context("no monitor")?;
        let position = monitor.switch().position();
        ensure!(position == 0.0, "the page rests at {position}");
        ensure!(monitor.active_index() == 0);
        Ok(())
    })
}

#[test]
fn a_button_released_behind_the_lock_does_not_stay_down() -> anyhow::Result<()> {
    in_a_session(|state| {
        let pointer = state.wayland.seat.get_pointer().context("no pointer")?;
        press(state, LEFT_BUTTON, ButtonState::Pressed);
        state.lock_screen(LockReason::Requested);
        press(state, LEFT_BUTTON, ButtonState::Released);
        state.finish_unlock();

        press(state, RIGHT_BUTTON, ButtonState::Pressed);
        ensure!(pointer.is_grabbed(), "a click holds the pointer");
        press(state, RIGHT_BUTTON, ButtonState::Released);
        ensure!(
            !pointer.is_grabbed(),
            "the button from before the lock still holds the pointer"
        );
        Ok(())
    })
}
