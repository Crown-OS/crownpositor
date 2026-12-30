//! A client that closes a menu and then unmaps its surface.

use std::{
    io::Write,
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use crownpositor_wayland::orphaned_popup;
use smithay::{
    reexports::wayland_server::{
        Client, Display,
        backend::{ClientData, ClientId, DisconnectReason},
        protocol::{wl_buffer::WlBuffer, wl_seat::WlSeat, wl_surface::WlSurface as ServerSurface},
    },
    utils::Serial,
    wayland::{
        buffer::BufferHandler,
        compositor::{CompositorClientState, CompositorHandler, CompositorState},
        shell::xdg::{
            PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
        },
    },
};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_compositor::WlCompositor, wl_registry, wl_surface::WlSurface},
};
use wayland_protocols::xdg::shell::client::{
    xdg_popup::XdgPopup, xdg_positioner::XdgPositioner, xdg_surface::XdgSurface,
    xdg_toplevel::XdgToplevel, xdg_wm_base::XdgWmBase,
};

struct Server {
    compositor: CompositorState,
    shell: XdgShellState,
}

#[derive(Default)]
struct ServerClient(CompositorClientState);

impl ClientData for ServerClient {
    fn initialized(&self, _client: ClientId) {}
    fn disconnected(&self, _client: ClientId, _reason: DisconnectReason) {}
}

impl CompositorHandler for Server {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ServerClient>().expect("client data").0
    }

    fn new_surface(&mut self, surface: &ServerSurface) {
        orphaned_popup::accept_commits_after_popup::<Self>(surface);
    }

    fn commit(&mut self, _surface: &ServerSurface) {}
}

impl BufferHandler for Server {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl XdgShellHandler for Server {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.shell
    }

    fn new_toplevel(&mut self, _surface: ToplevelSurface) {}

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        orphaned_popup::popup_created(&surface);
    }

    fn popup_destroyed(&mut self, surface: PopupSurface) {
        orphaned_popup::popup_destroyed(&surface);
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: WlSeat, _serial: Serial) {}

    fn reposition_request(&mut self, _: PopupSurface, _: PositionerState, _: u32) {}
}

smithay::delegate_dispatch2!(Server);

struct TestClient;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for TestClient {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(TestClient: WlCompositor);
delegate_noop!(TestClient: ignore WlSurface);
delegate_noop!(TestClient: ignore XdgWmBase);
delegate_noop!(TestClient: ignore XdgSurface);
delegate_noop!(TestClient: ignore XdgToplevel);
delegate_noop!(TestClient: ignore XdgPopup);
delegate_noop!(TestClient: XdgPositioner);

struct Harness {
    running: Arc<AtomicBool>,
    log: Log,
    server: Option<JoinHandle<()>>,
    connection: Connection,
    queue: EventQueue<TestClient>,
    compositor: WlCompositor,
    shell: XdgWmBase,
    positioner: XdgPositioner,
}

impl Harness {
    fn new() -> Self {
        let (server_socket, client_socket) = UnixStream::pair().expect("socket pair");
        let running = Arc::new(AtomicBool::new(true));
        let log = Log::default();
        let server = {
            let running = running.clone();
            let log = log.clone();
            thread::spawn(move || serve(server_socket, &running, log))
        };
        let connection = Connection::from_socket(client_socket).expect("client connection");
        let (globals, queue) = registry_queue_init::<TestClient>(&connection).expect("registry");
        let handle = queue.handle();
        let shell: XdgWmBase = globals.bind(&handle, 1..=3, ()).expect("shell");
        let positioner = shell.create_positioner(&handle, ());
        positioner.set_size(10, 10);
        positioner.set_anchor_rect(0, 0, 1, 1);
        Self {
            running,
            log,
            server: Some(server),
            connection,
            compositor: globals.bind(&handle, 1..=4, ()).expect("compositor"),
            shell,
            positioner,
            queue,
        }
    }

    /// Closes a menu, runs `after` on its surface and returns the error the
    /// client was disconnected with, if any.
    fn close_menu(&mut self, after: impl FnOnce(&Self, &WlSurface)) -> Option<u32> {
        let handle = self.queue.handle();
        let window = self.compositor.create_surface(&handle, ());
        let window = self.shell.get_xdg_surface(&window, &handle, ());
        window.get_toplevel(&handle, ());
        let menu = self.compositor.create_surface(&handle, ());
        let menu_role = self.shell.get_xdg_surface(&menu, &handle, ());
        let popup = menu_role.get_popup(Some(&window), &self.positioner, &handle, ());
        menu.commit();
        popup.destroy();
        menu_role.destroy();
        after(self, &menu);
        self.error_code()
    }

    fn error_code(&mut self) -> Option<u32> {
        let _ = self.queue.roundtrip(&mut TestClient);
        self.connection.protocol_error().map(|error| error.code)
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Release);
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log").write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("log")).into_owned()
    }
}

fn serve(socket: UnixStream, running: &AtomicBool, log: Log) {
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::ERROR)
        .with_writer(move || log.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let mut display = Display::<Server>::new().expect("display");
    let mut handle = display.handle();
    let mut state = Server {
        compositor: CompositorState::new::<Server>(&handle),
        shell: XdgShellState::new::<Server>(&handle),
    };
    handle
        .insert_client(socket, Arc::new(ServerClient::default()))
        .expect("insert client");
    while running.load(Ordering::Acquire) {
        let _ = display.dispatch_clients(&mut state);
        let _ = display.flush_clients();
        thread::sleep(Duration::from_millis(1));
    }
}

const NOT_CONSTRUCTED: u32 = 1;

#[test]
fn unmapping_the_surface_of_a_closed_menu_is_no_error() {
    let mut harness = Harness::new();
    let error = harness.close_menu(|_, surface| {
        surface.attach(None, 0, 0);
        surface.commit();
        surface.commit();
    });
    assert_eq!(error, None);
    assert_eq!(harness.log.text(), "");
}

#[test]
fn a_new_popup_on_the_surface_does_not_inherit_the_parent() {
    let mut harness = Harness::new();
    let error = harness.close_menu(|harness, surface| {
        let handle = harness.queue.handle();
        let role = harness.shell.get_xdg_surface(surface, &handle, ());
        role.get_popup(None, &harness.positioner, &handle, ());
        surface.commit();
    });
    assert_eq!(error, Some(NOT_CONSTRUCTED));
}
