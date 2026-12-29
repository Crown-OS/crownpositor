//! Windows that say what input reaches them, for the nested input test. Input
//! comes from `crownos_input_injector_v1`. Each line on standard input is a
//! command:
//!
//! ```text
//! window WIDTH HEIGHT    # maps a toplevel; surfaces are numbered from 0
//! menu SURFACE           # maps a popup of a window or a menu, with a grab
//! drag WINDOW            # asks for an interactive move with the last press
//! resize WINDOW          # asks to resize from the right edge
//! move X Y               # puts the pointer at X and Y percent of the output
//! push DX DY             # moves the pointer by a distance
//! button CODE 0|1        # an evdev button up or down
//! key CODE 0|1           # an evdev key up or down
//! lock-pointer WINDOW    # asks for a pointer lock
//! free-pointer WINDOW    # destroys that pointer lock
//! capture                # arms an input capture at the right edge
//! end-capture            # gives the pointer back to the middle of the output
//! lock-session           # locks through ext-session-lock
//! unlock-session
//! settle                 # waits for the events, then prints `settled`
//! ```

mod events;
mod surfaces;

use std::{
    collections::HashMap,
    io::{BufRead as _, Write as _},
    sync::mpsc::channel,
    time::{Duration, Instant},
};

use anyhow::{Context, bail};
use crownos_protocols::input::v1::client::{
    crownos_input_capture_v1::{CrownosInputCaptureV1, Edge},
    crownos_input_injector_v1::{ButtonState, CrownosInputInjectorV1, KeyState},
    crownos_input_manager_v1::CrownosInputManagerV1,
};
use wayland_client::{
    Connection, EventQueue, QueueHandle,
    globals::registry_queue_init,
    protocol::{
        wl_compositor::WlCompositor, wl_output::WlOutput, wl_pointer::WlPointer, wl_seat::WlSeat,
        wl_shm::WlShm,
    },
};
use wayland_protocols::{
    ext::session_lock::v1::client::{
        ext_session_lock_manager_v1::ExtSessionLockManagerV1, ext_session_lock_v1::ExtSessionLockV1,
    },
    wp::pointer_constraints::zv1::client::{
        zwp_locked_pointer_v1::ZwpLockedPointerV1,
        zwp_pointer_constraints_v1::{Lifetime, ZwpPointerConstraintsV1},
    },
    xdg::shell::client::{xdg_toplevel::ResizeEdge, xdg_wm_base::XdgWmBase},
};

use surfaces::Mapped;

const COMMAND_TIME: Duration = Duration::from_millis(60);
const WINDOW_TIME: Duration = Duration::from_millis(500);
const SETTLE_TIME: Duration = Duration::from_millis(600);
const POLL: Duration = Duration::from_millis(5);

fn say(line: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{line}");
    let _ = stdout.flush();
}

struct Probe {
    compositor: WlCompositor,
    shm: WlShm,
    seat: WlSeat,
    pointer: WlPointer,
    output: WlOutput,
    output_size: (i32, i32),
    output_scale: i32,
    shell: XdgWmBase,
    input: CrownosInputManagerV1,
    injector: CrownosInputInjectorV1,
    constraints: ZwpPointerConstraintsV1,
    session_locks: ExtSessionLockManagerV1,
    session_lock: Option<ExtSessionLockV1>,
    capture: Option<CrownosInputCaptureV1>,
    surfaces: Vec<Mapped>,
    pointer_locks: HashMap<usize, ZwpLockedPointerV1>,
    last_serial: u32,
}

impl Probe {
    /// Carries out one command and returns how long its events may take.
    fn run(&mut self, command: &str, handle: &QueueHandle<Self>) -> anyhow::Result<Duration> {
        let mut words = command.split_whitespace();
        let name = words.next().unwrap_or_default();
        let numbers = words
            .map(str::parse)
            .collect::<Result<Vec<i32>, _>>()
            .with_context(|| format!("bad argument in `{command}`"))?;
        match (name, numbers.as_slice()) {
            ("window", [width, height]) => {
                self.map_window((*width, *height), handle);
                return Ok(WINDOW_TIME);
            }
            ("menu", [parent]) => {
                self.map_menu(usize::try_from(*parent)?, handle)?;
                return Ok(WINDOW_TIME);
            }
            ("drag", [window]) => self
                .surface(usize::try_from(*window)?)?
                .toplevel
                .as_ref()
                .context("only a window can be dragged")?
                ._move(&self.seat, self.last_serial),
            ("resize", [window]) => self
                .surface(usize::try_from(*window)?)?
                .toplevel
                .as_ref()
                .context("only a window can be resized")?
                .resize(&self.seat, self.last_serial, ResizeEdge::Right),
            ("move", [x, y]) => {
                let (x, y) = self.at_percent(*x, *y);
                self.injector.pointer_motion_absolute(&self.output, x, y);
                self.injector.frame(0, 0);
            }
            ("push", [dx, dy]) => {
                self.injector.pointer_motion(f64::from(*dx), f64::from(*dy));
                self.injector.frame(0, 0);
            }
            ("button", [code, down]) => {
                let state = match down {
                    0 => ButtonState::Released,
                    _ => ButtonState::Pressed,
                };
                self.injector.button(u32::try_from(*code)?, state);
                self.injector.frame(0, 0);
            }
            ("key", [code, down]) => {
                let state = match down {
                    0 => KeyState::Released,
                    _ => KeyState::Pressed,
                };
                self.injector.key(u32::try_from(*code)?, state);
                self.injector.frame(0, 0);
            }
            ("lock-pointer", [window]) => {
                let window = usize::try_from(*window)?;
                let lock = self.constraints.lock_pointer(
                    &self.surface(window)?.surface,
                    &self.pointer,
                    None,
                    Lifetime::Persistent,
                    handle,
                    window,
                );
                self.pointer_locks.insert(window, lock);
            }
            ("free-pointer", [window]) => self
                .pointer_locks
                .remove(&usize::try_from(*window)?)
                .context("that window has no pointer lock")?
                .destroy(),
            ("capture", []) => {
                let capture = self.input.create_capture(&self.seat, handle, ());
                capture.arm(Edge::Right);
                self.capture = Some(capture);
            }
            ("end-capture", []) => {
                let (x, y) = self.at_percent(50, 50);
                let capture = self.capture.as_ref().context("no capture")?;
                capture.release(&self.output, x, y);
            }
            ("lock-session", []) => {
                let lock = self.session_locks.lock(handle, ());
                self.map_lock_surface(&lock, handle);
                self.session_lock = Some(lock);
            }
            ("unlock-session", []) => self
                .session_lock
                .take()
                .context("the session is not locked")?
                .unlock_and_destroy(),
            ("settle", []) => return Ok(SETTLE_TIME),
            _ => bail!("unknown command `{command}`"),
        }
        Ok(COMMAND_TIME)
    }

    fn at_percent(&self, x: i32, y: i32) -> (f64, f64) {
        let along =
            |percent: i32, length: i32| f64::from(percent * length / self.output_scale) / 100.0;
        (along(x, self.output_size.0), along(y, self.output_size.1))
    }
}

fn dispatch_for(
    time: Duration,
    queue: &mut EventQueue<Probe>,
    probe: &mut Probe,
) -> anyhow::Result<()> {
    let started = Instant::now();
    while started.elapsed() < time {
        queue.flush()?;
        if let Some(guard) = queue.prepare_read() {
            // No event yet is reported as an error too; a real one comes back
            // from the next flush.
            let _ = guard.read();
        }
        queue.dispatch_pending(probe)?;
        std::thread::sleep(POLL);
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let connection = Connection::connect_to_env().context("no Wayland display")?;
    let (globals, mut queue) = registry_queue_init::<Probe>(&connection)?;
    let handle = queue.handle();
    let seat: WlSeat = globals.bind(&handle, 5..=5, ())?;
    let input: CrownosInputManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .context("the input injector is not offered")?;
    seat.get_keyboard(&handle, ());
    let mut probe = Probe {
        compositor: globals.bind(&handle, 4..=4, ())?,
        shm: globals.bind(&handle, 1..=1, ())?,
        pointer: seat.get_pointer(&handle, ()),
        output: globals.bind(&handle, 2..=2, ())?,
        output_size: (0, 0),
        output_scale: 1,
        shell: globals.bind(&handle, 1..=1, ())?,
        injector: input.create_injector(&seat, &handle, ()),
        input,
        constraints: globals.bind(&handle, 1..=1, ())?,
        session_locks: globals.bind(&handle, 1..=1, ())?,
        session_lock: None,
        capture: None,
        surfaces: Vec::new(),
        pointer_locks: HashMap::new(),
        last_serial: 0,
        seat,
    };
    queue.roundtrip(&mut probe)?;
    say("ready");

    let (sender, commands) = channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    loop {
        for command in commands.try_iter() {
            let time = probe.run(command.trim(), &handle)?;
            dispatch_for(time, &mut queue, &mut probe)?;
            if command.trim() == "settle" {
                say("settled");
            }
        }
        dispatch_for(POLL, &mut queue, &mut probe)?;
    }
}
