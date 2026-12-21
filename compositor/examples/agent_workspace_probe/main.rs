//! Plays an agent and the shell for the nested agent workspace test.
//!
//! `agent_workspace_probe agent` reads commands on standard input and prints what the
//! compositor answers:
//!
//! ```text
//! create <task>            ->  ready <identifier> <colour> | closed
//! cursor <identifier>      ->  created <seat> | revoked <reason>
//! fill-workspaces          ->  filled
//! revoke-agents            ->  revoke requested
//! click                    ->  (the cursor clicks the middle of its workspace)
//! watch|takeover|resume|stop <identifier>
//!                          ->  watched <identifier> <0|1>, paused, resumed, stopped,
//!                              control <identifier> <state>, removed <identifier>
//! ```
//!
//! `agent_workspace_probe window` maps one window and prints `enter <output>` for each output
//! it enters, `seat <seat>` when the compositor has its pointer of a seat, `pointer <seat>`
//! when a seat's pointer enters it and `button <seat>` when a seat presses the left button
//! on it.

use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead as _, Write as _},
    os::fd::AsFd,
    time::Duration,
};

use anyhow::{Context, bail};
use crownos_protocols::{
    agent_cursor::v1::client::{
        crownos_agent_cursor_manager_v1::CrownosAgentCursorManagerV1,
        crownos_agent_cursor_v1::{self as cursor, CrownosAgentCursorV1},
    },
    agent_workspace::v1::client::{
        crownos_agent_workspace_control_v1::{self as control, CrownosAgentWorkspaceControlV1},
        crownos_agent_workspace_manager_v1::CrownosAgentWorkspaceManagerV1,
        crownos_agent_workspace_v1::{self as workspace, CrownosAgentWorkspaceV1},
    },
};
use rustix::fs::MemfdFlags;
use wayland_client::{
    Connection, Dispatch, Proxy as _, QueueHandle, WEnum,
    backend::ObjectId,
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_compositor::WlCompositor,
        wl_output::{self, WlOutput},
        wl_pointer::{self, WlPointer},
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
        wl_shm,
        wl_shm::WlShm,
        wl_shm_pool::WlShmPool,
        wl_surface::{self, WlSurface},
    },
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::XdgToplevel,
    xdg_wm_base::{self, XdgWmBase},
};

const BUTTON_LEFT: u32 = 0x110;
const WINDOW_SIZE: i32 = 400;

fn print_line(line: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{line}");
    let _ = stdout.flush();
}

#[derive(Default)]
struct Probe {
    outputs: HashMap<u32, String>,
    seats: HashMap<u32, String>,
    configured: Option<u32>,
    /// The seats whose pointer the window asked for since the last roundtrip.
    requested_pointers: Vec<String>,
    /// The identifier of each agent workspace object, once it is ready.
    workspace_identifiers: HashMap<ObjectId, String>,
}

impl Dispatch<WlRegistry, GlobalListContents> for Probe {
    fn event(
        _: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_seat" => {
                    let _: WlSeat = registry.bind(name, version.min(7), handle, name);
                }
                "wl_output" => {
                    let _: WlOutput = registry.bind(name, version.min(4), handle, name);
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<WlOutput, u32> for Probe {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        global: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            state.outputs.insert(*global, name);
        }
    }
}

impl Dispatch<WlSeat, u32> for Probe {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        global: &u32,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            wl_seat::Event::Name { name } => {
                state.seats.insert(*global, name);
            }
            wl_seat::Event::Capabilities {
                capabilities: WEnum::Value(capabilities),
            } if capabilities.contains(wl_seat::Capability::Pointer) => {
                let _ = seat.get_pointer(handle, *global);
                let name = state.seats.get(global).cloned().unwrap_or_default();
                state.requested_pointers.push(name);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlPointer, u32> for Probe {
    fn event(
        state: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        seat: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let name = state.seats.get(seat).cloned().unwrap_or_default();
        match event {
            wl_pointer::Event::Enter { .. } => print_line(&format!("pointer {name}")),
            wl_pointer::Event::Button {
                button: BUTTON_LEFT,
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } => print_line(&format!("button {name}")),
            _ => {}
        }
    }
}

impl Dispatch<WlSurface, ()> for Probe {
    fn event(
        state: &mut Self,
        _: &WlSurface,
        event: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_surface::Event::Enter { output } = event {
            let name = output
                .data::<u32>()
                .and_then(|global| state.outputs.get(global).cloned())
                .unwrap_or_default();
            print_line(&format!("enter {name}"));
        }
    }
}

impl Dispatch<XdgWmBase, ()> for Probe {
    fn event(
        _: &mut Self,
        base: &XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for Probe {
    fn event(
        state: &mut Self,
        surface: &XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            state.configured = Some(serial);
        }
    }
}

impl Dispatch<CrownosAgentWorkspaceV1, ()> for Probe {
    fn event(
        state: &mut Self,
        workspace_object: &CrownosAgentWorkspaceV1,
        event: workspace::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            workspace::Event::Ready { identifier, color } => {
                print_line(&format!("ready {identifier} {color:06x}"));
                state
                    .workspace_identifiers
                    .insert(workspace_object.id(), identifier);
            }
            workspace::Event::Watched { watched } => {
                let identifier = state
                    .workspace_identifiers
                    .get(&workspace_object.id())
                    .cloned()
                    .unwrap_or_default();
                print_line(&format!("watched {identifier} {watched}"));
            }
            workspace::Event::Paused => print_line("paused"),
            workspace::Event::Resumed => print_line("resumed"),
            workspace::Event::Stopped => print_line("stopped"),
            workspace::Event::Closed => print_line("closed"),
            _ => {}
        }
    }
}

impl Dispatch<CrownosAgentWorkspaceControlV1, ()> for Probe {
    fn event(
        _: &mut Self,
        _: &CrownosAgentWorkspaceControlV1,
        event: control::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            control::Event::AgentWorkspace {
                identifier, state, ..
            } => {
                let state = match state {
                    WEnum::Value(state) => format!("{state:?}").to_lowercase(),
                    WEnum::Unknown(value) => value.to_string(),
                };
                print_line(&format!("control {identifier} {state}"));
            }
            control::Event::Removed { identifier } => print_line(&format!("removed {identifier}")),
            _ => {}
        }
    }
}

impl Dispatch<CrownosAgentCursorV1, ()> for Probe {
    fn event(
        _: &mut Self,
        _: &CrownosAgentCursorV1,
        event: cursor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            cursor::Event::Created { seat } => print_line(&format!("created {seat}")),
            cursor::Event::Revoked { reason } => {
                let reason = match reason {
                    WEnum::Value(reason) => format!("{reason:?}").to_lowercase(),
                    WEnum::Unknown(value) => value.to_string(),
                };
                print_line(&format!("revoked {reason}"));
            }
            _ => {}
        }
    }
}

delegate_noop!(Probe: ignore WlCompositor);
delegate_noop!(Probe: ignore WlShm);
delegate_noop!(Probe: ignore WlShmPool);
delegate_noop!(Probe: ignore WlBuffer);
delegate_noop!(Probe: ignore XdgToplevel);
delegate_noop!(Probe: ignore CrownosAgentWorkspaceManagerV1);
delegate_noop!(Probe: ignore CrownosAgentCursorManagerV1);

fn main() -> anyhow::Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("agent") => agent(),
        Some("window") => window(),
        _ => bail!("say agent or window"),
    }
}

fn window() -> anyhow::Result<()> {
    let connection = Connection::connect_to_env().context("no Wayland display")?;
    let (globals, mut queue) = registry_queue_init::<Probe>(&connection)?;
    let handle = queue.handle();
    let mut probe = Probe::default();
    for global in globals.contents().clone_list() {
        match global.interface.as_str() {
            "wl_seat" => {
                let _: WlSeat = globals.registry().bind(
                    global.name,
                    global.version.min(7),
                    &handle,
                    global.name,
                );
            }
            "wl_output" => {
                let _: WlOutput = globals.registry().bind(
                    global.name,
                    global.version.min(4),
                    &handle,
                    global.name,
                );
            }
            _ => {}
        }
    }
    let compositor: WlCompositor = globals.bind(&handle, 4..=6, ())?;
    let shm: WlShm = globals.bind(&handle, 1..=1, ())?;
    let base: XdgWmBase = globals.bind(&handle, 1..=5, ())?;
    queue.roundtrip(&mut probe)?;
    let surface = compositor.create_surface(&handle, ());
    let xdg = base.get_xdg_surface(&surface, &handle, ());
    let toplevel = xdg.get_toplevel(&handle, ());
    toplevel.set_title("agent workspace probe".to_owned());
    toplevel.set_app_id("agent-workspace-probe".to_owned());
    surface.commit();
    while probe.configured.is_none() {
        queue.blocking_dispatch(&mut probe)?;
    }
    let stride = WINDOW_SIZE * 4;
    let length = usize::try_from(stride * WINDOW_SIZE)?;
    let mut memfd = File::from(rustix::fs::memfd_create(
        "agent-workspace-probe",
        MemfdFlags::CLOEXEC,
    )?);
    memfd.write_all(&vec![0xc0; length])?;
    let pool = shm.create_pool(memfd.as_fd(), i32::try_from(length)?, &handle, ());
    let buffer = pool.create_buffer(
        0,
        WINDOW_SIZE,
        WINDOW_SIZE,
        stride,
        wl_shm::Format::Argb8888,
        &handle,
        (),
    );
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    print_line("mapped");
    loop {
        let requested = std::mem::take(&mut probe.requested_pointers);
        queue.roundtrip(&mut probe)?;
        for name in requested {
            print_line(&format!("seat {name}"));
        }
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, WINDOW_SIZE, WINDOW_SIZE);
        surface.commit();
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn agent() -> anyhow::Result<()> {
    let connection = Connection::connect_to_env().context("no Wayland display")?;
    let (globals, mut queue) = registry_queue_init::<Probe>(&connection)?;
    let handle = queue.handle();
    let workspaces: CrownosAgentWorkspaceManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .context("the agent workspace manager is not offered")?;
    let cursors: CrownosAgentCursorManagerV1 = globals
        .bind(&handle, 2..=2, ())
        .context("the agent cursor manager version 2 is not offered")?;
    let control: CrownosAgentWorkspaceControlV1 = globals
        .bind(&handle, 1..=1, ())
        .context("the agent workspace control is not offered")?;
    let mut probe = Probe::default();
    let mut objects: Vec<CrownosAgentWorkspaceV1> = Vec::new();
    let mut cursor: Option<CrownosAgentCursorV1> = None;
    let (lines, input) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if lines.send(line).is_err() {
                return;
            }
        }
    });
    loop {
        queue.roundtrip(&mut probe)?;
        let line = match input.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => line,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        };
        let (command, argument) = line.split_once(' ').unwrap_or((line.as_str(), ""));
        let argument = argument.to_owned();
        match command {
            "create" => objects.push(workspaces.create(
                "Probe".to_owned(),
                argument,
                std::process::id(),
                &handle,
                (),
            )),
            "cursor" => cursor = Some(cursors.create_cursor_in(argument, &handle, ())),
            "click" => {
                if let Some(cursor) = &cursor {
                    cursor.pointer_motion_absolute(200.0, 200.0);
                    cursor.frame(0);
                    cursor.button(BUTTON_LEFT, cursor::ButtonState::Pressed);
                    cursor.frame(0);
                    cursor.button(BUTTON_LEFT, cursor::ButtonState::Released);
                    cursor.frame(0);
                }
            }
            "fill-workspaces" | "revoke-agents" => {
                let mut client = crownpositor_control::crownpositor::Client::connect()?;
                let (action, count, answer) = if command == "fill-workspaces" {
                    ("create-workspace", 16, "filled")
                } else {
                    ("revoke-agents", 1, "revoke requested")
                };
                for _ in 0..count {
                    let pending = client.action(action.to_owned())?;
                    client.wait(pending, Some(Duration::from_secs(5)))?;
                }
                print_line(answer);
            }
            "watch" => control.watch(argument),
            "takeover" => control.take_over(argument),
            "resume" => control.resume(argument),
            "stop" => control.stop(argument),
            other => print_line(&format!("unknown {other}")),
        }
    }
}
