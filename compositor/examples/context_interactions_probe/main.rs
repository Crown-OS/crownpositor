//! Binds `crownos_context_manager_v1` at version 3 and prints one line for
//! each interaction, selection and activity event, for the nested context
//! interactions test. Each line on standard input is a command:
//!
//! ```text
//! type    # injects five presses of the A key through crownos_input_injector_v1
//! copy    # sets the clipboard over ext-data-control, with two text mime types
//! ```
//!
//! It prints:
//!
//! ```text
//! bound
//! window <app id>
//! interaction <kind> <origin> <detail>
//! selection <kind> <mime types>
//! input text=<count>
//! injected text=<count>
//! ```

use std::io::{BufRead as _, Write as _};

use anyhow::Context;
use crownos_protocols::{
    context::v1::client::{
        crownos_context_manager_v1::{self as manager, CrownosContextManagerV1},
        crownos_context_window_v1::{self, CrownosContextWindowV1},
    },
    input::v1::client::{
        crownos_input_injector_v1::{CrownosInputInjectorV1, KeyState},
        crownos_input_manager_v1::CrownosInputManagerV1,
    },
};
use wayland_client::{
    Connection, Dispatch, QueueHandle, WEnum, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry::WlRegistry, wl_seat::WlSeat},
};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::ExtDataControlOfferV1,
    ext_data_control_source_v1::ExtDataControlSourceV1,
};

const VERSION: u32 = 3;
const KEY_A: u32 = 30;
const PRESSES: u32 = 5;
const MIME_TYPES: [&str; 2] = ["text/plain;charset=utf-8", "text/plain"];

struct Printer;

fn print_line(line: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{line}");
    let _ = stdout.flush();
}

fn name_of<T: std::fmt::Debug>(value: WEnum<T>) -> String {
    match value {
        WEnum::Value(value) => format!("{value:?}"),
        WEnum::Unknown(raw) => format!("unknown-{raw}"),
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Printer {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<CrownosContextManagerV1, ()> for Printer {
    fn event(
        _: &mut Self,
        _: &CrownosContextManagerV1,
        event: manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            manager::Event::Interaction {
                kind,
                detail,
                origin,
            } => print_line(&format!(
                "interaction {} {} {detail}",
                name_of(kind),
                name_of(origin)
            )),
            manager::Event::Selection {
                kind, mime_types, ..
            } => print_line(&format!("selection {} {mime_types}", name_of(kind))),
            manager::Event::InputActivity { text, .. } => print_line(&format!("input text={text}")),
            manager::Event::InjectedActivity { text, .. } => {
                print_line(&format!("injected text={text}"))
            }
            manager::Event::Session { state } => print_line(&format!("session {}", name_of(state))),
            manager::Event::Revoked { .. } => print_line("revoked"),
            _ => {}
        }
    }

    wayland_client::event_created_child!(Printer, CrownosContextManagerV1, [
        manager::EVT_WINDOW_OPCODE => (CrownosContextWindowV1, ()),
    ]);
}

impl Dispatch<ExtDataControlDeviceV1, ()> for Printer {
    fn event(
        _: &mut Self,
        _: &ExtDataControlDeviceV1,
        _: ext_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    wayland_client::event_created_child!(Printer, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<CrownosContextWindowV1, ()> for Printer {
    fn event(
        _: &mut Self,
        _: &CrownosContextWindowV1,
        event: crownos_context_window_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let crownos_context_window_v1::Event::AppId { app_id } = event {
            print_line(&format!("window {app_id}"));
        }
    }
}

delegate_noop!(Printer: ignore CrownosInputManagerV1);
delegate_noop!(Printer: ignore CrownosInputInjectorV1);
delegate_noop!(Printer: ignore WlSeat);
delegate_noop!(Printer: ignore ExtDataControlManagerV1);
delegate_noop!(Printer: ignore ExtDataControlOfferV1);
delegate_noop!(Printer: ignore ExtDataControlSourceV1);

/// What the commands on standard input act through.
struct Commands {
    connection: Connection,
    handle: QueueHandle<Printer>,
    injector: CrownosInputInjectorV1,
    data_control: ExtDataControlManagerV1,
    device: ExtDataControlDeviceV1,
}

impl Commands {
    fn run(&self, command: &str) -> anyhow::Result<()> {
        match command {
            "type" => self.type_keys(),
            "copy" => self.copy(),
            _ => {}
        }
        self.connection.flush()?;
        Ok(())
    }

    fn type_keys(&self) {
        for _ in 0..PRESSES {
            for state in [KeyState::Pressed, KeyState::Released] {
                self.injector.key(KEY_A, state);
                self.injector.frame(0, 0);
            }
        }
    }

    fn copy(&self) {
        let source = self.data_control.create_data_source(&self.handle, ());
        for mime_type in MIME_TYPES {
            source.offer(mime_type.to_owned());
        }
        self.device.set_selection(Some(&source));
    }
}

fn main() -> anyhow::Result<()> {
    let connection = Connection::connect_to_env().context("no Wayland display")?;
    let (globals, mut queue) = registry_queue_init::<Printer>(&connection)?;
    let handle = queue.handle();
    let _manager: CrownosContextManagerV1 = globals
        .bind(&handle, VERSION..=VERSION, ())
        .context("the context global is not offered at version 3")?;
    let seat: WlSeat = globals.bind(&handle, 1..=1, ())?;
    let input: CrownosInputManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .context("the input injector is not offered")?;
    let data_control: ExtDataControlManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .context("ext-data-control is not offered")?;
    let commands = Commands {
        injector: input.create_injector(&seat, &handle, ()),
        device: data_control.get_data_device(&seat, &handle, ()),
        data_control,
        handle: handle.clone(),
        connection: connection.clone(),
    };
    queue.roundtrip(&mut Printer)?;
    print_line("bound");

    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if let Err(error) = commands.run(line.trim()) {
                print_line(&format!("error {error}"));
            }
        }
    });
    loop {
        queue.blocking_dispatch(&mut Printer)?;
    }
}
