//! What the built-in lock lets go of, on a whole `State` without a backend.
//!
//! `State` takes its socket directory and its configuration from the
//! environment, so each test runs once more in a child process that has its
//! own, away from the session of the person who runs the tests.

use std::process::Command;

use anyhow::{Context, ensure};
use calloop::EventLoop;
use protocols::crownos_input::{ButtonState, InjectedEvent, InjectedFrame};
use smithay::{
    output::{Mode, PhysicalProperties, Subpixel},
    utils::Transform,
};

use super::LockReason;
use crate::{
    shell::{
        monitor::{OutputDescriptor, Presence},
        output_kind::OutputKind,
    },
    state::State,
};

const IN_CHILD: &str = "CROWN_TEST_IN_CHILD";
const NOWHERE: &str = "/nonexistent";
const FRAME_SECONDS: f32 = 1.0 / 60.0;
const LEFT_BUTTON: u32 = 0x110;
const RIGHT_BUTTON: u32 = 0x111;

fn in_a_session(body: impl FnOnce(&mut State) -> anyhow::Result<()>) -> anyhow::Result<()> {
    if std::env::var_os(IN_CHILD).is_some() {
        let mut event_loop = EventLoop::try_new()?;
        let mut state = State::try_new(&mut event_loop)?;
        plug_monitor(&mut state);
        return body(&mut state);
    }
    let thread = std::thread::current();
    let test = thread.name().context("the test has no name")?;
    let home = tempfile::tempdir()?;
    let no_bus = format!("unix:path={NOWHERE}/bus");
    let output = Command::new(std::env::current_exe()?)
        .args(["--exact", test, "--nocapture"])
        .env_clear()
        .env(IN_CHILD, "1")
        .env("HOME", home.path())
        .env("XDG_RUNTIME_DIR", home.path())
        .env("CROWN_CONFIG_DIR", home.path())
        .env("CROWN_XWAYLAND_SATELLITE", NOWHERE)
        .env("DBUS_SESSION_BUS_ADDRESS", &no_bus)
        .env("DBUS_SYSTEM_BUS_ADDRESS", &no_bus)
        .output()?;
    ensure!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

fn plug_monitor(state: &mut State) {
    let mode = Mode {
        size: (1920, 1080).into(),
        refresh: 60_000,
    };
    state.shell.add_output(
        &state.common.display_handle,
        &state.config.current,
        OutputDescriptor {
            name: "TEST-1".to_owned(),
            physical: PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Test".into(),
                model: "Monitor".into(),
                serial_number: "1".into(),
            },
            modes: vec![mode],
            preferred: Some(mode),
            current: mode,
            native_transform: Transform::Normal,
            serial: None,
            edid: None,
            presence: Presence::Shown,
            kind: OutputKind::Physical,
        },
    );
    state
        .shell
        .apply_output_settings(&state.config.current, None);
    state.shell.hand_keyboard_back();
}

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
