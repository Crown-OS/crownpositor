mod backend;
use crownpositor_color as color;
use crownpositor_display::brightness;
use crownpositor_session::{controls, termination};
mod handlers;
mod input;
use crownpositor_layout as layout;
mod logging;
mod menu;
mod rendering;
use crownpositor_effects::shaders;
mod shell;
mod state;
mod utils;
mod xwayland;

use anyhow::Context;
use calloop::EventLoop;

use crate::state::State;
pub use crate::state::{Exit, RESTART_SESSION_STATUS};

pub fn run() -> anyhow::Result<Exit> {
    logging::init();

    let mut event_loop =
        EventLoop::<State>::try_new().with_context(|| "Failed to initialize the event loop")?;
    let mut state = State::try_new(&mut event_loop)?;
    termination::watch(&state.common.tasks, |state: &mut State| {
        state.common.end_session(Exit::Quit)
    });

    let preference = backend::Preference::detect();
    match preference {
        backend::Preference::Winit => backend::winit::init(&mut state)?,
        backend::Preference::Kms => backend::kms::init(&mut state)?,
    }
    tracing::info!(backend = state.backend.name(), "backend started");
    state.focus_primary();
    state.configure_capture_sync();
    state.init_lock_screen();

    // Safety: no other thread is reading the environment yet.
    unsafe { state::session_env::enter_wayland_session(&state.common.socket_name) };
    tracing::info!(socket = ?state.common.socket_name, "crownpositor is running");

    // A nested session must not repoint the host's activated services at it.
    let owns_session_bus = preference == backend::Preference::Kms;
    if owns_session_bus {
        state.export_session_environment();
    }

    // Outputs exist and the socket is live, so a bar or wallpaper that connects
    // immediately has something to anchor to.
    state.start_session_apps();
    state.start_control_service();

    event_loop
        .run(None, &mut state, State::finish_dispatch)
        .with_context(|| "The event loop stopped unexpectedly")?;
    state.persist_pending_output_config();
    Ok(state.common.exit)
}
