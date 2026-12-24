//! Creates an agent cursor, then one more for each `again` line on standard input, and prints
//! what the compositor answers for each, for the nested agent cursor test. A `shape` line asks
//! for a cursor shape device on every seat it ever saw, as a toolkit does when a seat appears:
//!
//! ```text
//! created <seat>
//! revoked <reason>
//! shaped
//! ```

use std::io::{BufRead as _, Write as _};

use anyhow::Context;
use crownos_protocols::agent_cursor::v1::client::{
    crownos_agent_cursor_manager_v1::CrownosAgentCursorManagerV1,
    crownos_agent_cursor_v1::{self as cursor, CrownosAgentCursorV1},
};
use wayland_client::{
    Connection, Dispatch, QueueHandle, WEnum, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_pointer::WlPointer,
        wl_registry::{self, WlRegistry},
        wl_seat::WlSeat,
    },
};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::WpCursorShapeDeviceV1,
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};

#[derive(Default)]
struct Printer {
    seats: Vec<WlSeat>,
}

fn print_line(line: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{line}");
    let _ = stdout.flush();
}

impl Dispatch<WlRegistry, GlobalListContents> for Printer {
    fn event(
        printer: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name, interface, ..
        } = event
            && interface == "wl_seat"
        {
            printer.seats.push(registry.bind(name, 1, queue, ()));
        }
    }
}

impl Dispatch<CrownosAgentCursorV1, ()> for Printer {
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

delegate_noop!(Printer: ignore CrownosAgentCursorManagerV1);
delegate_noop!(Printer: ignore WlSeat);
delegate_noop!(Printer: ignore WlPointer);
delegate_noop!(Printer: ignore WpCursorShapeManagerV1);
delegate_noop!(Printer: ignore WpCursorShapeDeviceV1);

fn main() -> anyhow::Result<()> {
    let connection = Connection::connect_to_env().context("no Wayland display")?;
    let (globals, mut queue) = registry_queue_init::<Printer>(&connection)?;
    let manager: CrownosAgentCursorManagerV1 = globals
        .bind(&queue.handle(), 1..=1, ())
        .context("the agent cursor global is not offered")?;
    let shapes: WpCursorShapeManagerV1 = globals
        .bind(&queue.handle(), 1..=1, ())
        .context("the cursor shape global is not offered")?;
    let mut printer = Printer::default();
    let mut cursors =
        vec![manager.create_cursor("probe".to_owned(), 0x00_80_ff, &queue.handle(), ())];
    queue.roundtrip(&mut printer)?;
    let (lines, input) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if lines.send(line).is_err() {
                return;
            }
        }
    });
    loop {
        queue.roundtrip(&mut printer)?;
        match input.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(line) if line == "again" => {
                cursors.push(manager.create_cursor(
                    "probe".to_owned(),
                    0x00_80_ff,
                    &queue.handle(),
                    (),
                ));
            }
            Ok(line) if line == "shape" => {
                for seat in &printer.seats {
                    let pointer = seat.get_pointer(&queue.handle(), ());
                    shapes.get_pointer(&pointer, &queue.handle(), ());
                }
                queue.roundtrip(&mut printer)?;
                print_line("shaped");
            }
            Ok(_) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}
