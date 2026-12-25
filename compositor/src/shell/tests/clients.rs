//! Real toplevels for shell tests, from a client in this process.
//!
//! A `Tile` needs a live client surface, but not one on the shell's own
//! display: these windows live on a small display of their own.

use std::{
    os::{fd::AsFd, unix::net::UnixStream},
    sync::Arc,
};

use anyhow::Context;
use config::ResolvedRule;
use smithay::{
    backend::renderer::utils::on_commit_buffer_handler,
    delegate_dispatch2,
    desktop::Window,
    reexports::wayland_server::{
        Client, Display,
        backend::ClientData,
        protocol::{wl_buffer, wl_seat, wl_surface::WlSurface},
    },
    utils::Serial,
    wayland::{
        buffer::BufferHandler,
        compositor::{CompositorClientState, CompositorHandler, CompositorState, with_states},
        shell::xdg::{
            Configure, PopupSurface, PositionerState, SurfaceCachedState, ToplevelSurface,
            XdgShellHandler, XdgShellState,
        },
        shm::{ShmHandler, ShmState},
    },
};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, delegate_noop,
    protocol::{
        wl_buffer::WlBuffer, wl_compositor::WlCompositor, wl_registry, wl_shm, wl_shm::WlShm,
        wl_shm_pool::WlShmPool, wl_surface::WlSurface as ClientSurface,
    },
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};

use crate::{shell::tile::Tile, utils::id::WindowId};

const TITLEBAR: i32 = 36;
const WIDEST: i32 = 4096;
const TALLEST: i32 = 4096;

#[derive(Default)]
struct Peer(CompositorClientState);

impl ClientData for Peer {}

struct Host {
    compositor: CompositorState,
    shm: ShmState,
    xdg: XdgShellState,
    opened: Vec<ToplevelSurface>,
    windows: Vec<Window>,
    acks: Vec<(WlSurface, Serial)>,
}

impl CompositorHandler for Host {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<Peer>().expect("a test client").0
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        for window in &self.windows {
            if window
                .toplevel()
                .is_some_and(|toplevel| toplevel.wl_surface() == surface)
            {
                window.on_commit();
            }
        }
    }
}

impl BufferHandler for Host {
    fn buffer_destroyed(&mut self, _: &wl_buffer::WlBuffer) {}
}

impl ShmHandler for Host {
    fn shm_state(&self) -> &ShmState {
        &self.shm
    }
}

impl XdgShellHandler for Host {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg
    }
    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        surface.send_configure();
        self.opened.push(surface);
    }
    fn new_popup(&mut self, _: PopupSurface, _: PositionerState) {}
    fn grab(&mut self, _: PopupSurface, _: wl_seat::WlSeat, _: Serial) {}
    fn reposition_request(&mut self, _: PopupSurface, _: PositionerState, _: u32) {}
    fn ack_configure(&mut self, surface: WlSurface, configure: Configure) {
        if let Configure::Toplevel(configure) = configure {
            self.acks.push((surface, configure.serial));
        }
    }
}

delegate_dispatch2!(Host);

/// One toplevel as its client sees it.
struct Toplevel {
    surface: ClientSurface,
    xdg_surface: XdgSurface,
    toplevel: XdgToplevel,
    size: (i32, i32),
    asked: Option<(i32, i32)>,
    serial: Option<u32>,
    /// Never acks a configure and never draws again.
    hung: bool,
    open: bool,
}

#[derive(Default)]
struct App {
    globals: Vec<(u32, String, u32)>,
    toplevels: Vec<Toplevel>,
}

pub struct Clients {
    display: Display<Host>,
    host: Host,
    connection: Connection,
    queue: EventQueue<App>,
    app: App,
    compositor: WlCompositor,
    wm_base: XdgWmBase,
    pool: WlShmPool,
}

/// What a window is opened with.
#[derive(Debug, Clone, Copy, Default)]
pub struct Opening {
    pub size: (i32, i32),
    pub min: (i32, i32),
    pub max: (i32, i32),
    pub floating: bool,
    pub hung: bool,
}

impl Clients {
    pub fn new() -> anyhow::Result<Self> {
        let mut display = Display::<Host>::new()?;
        let handle = display.handle();
        let mut host = Host {
            compositor: CompositorState::new_v6::<Host>(&handle),
            shm: ShmState::new::<Host>(&handle, Vec::new()),
            xdg: XdgShellState::new::<Host>(&handle),
            opened: Vec::new(),
            windows: Vec::new(),
            acks: Vec::new(),
        };
        let (near, far) = UnixStream::pair()?;
        display
            .handle()
            .insert_client(far, Arc::new(Peer::default()))?;
        let connection = Connection::from_socket(near)?;
        let mut queue = connection.new_event_queue::<App>();
        let qh = queue.handle();
        let registry = connection.display().get_registry(&qh, ());
        let mut app = App::default();
        for _ in 0..2 {
            exchange(&mut display, &mut host, &connection, &mut queue, &mut app)?;
        }
        let global = |interface: &str| {
            app.globals
                .iter()
                .find(|(_, name, _)| name == interface)
                .map(|(name, _, version)| (*name, *version))
                .with_context(|| format!("no {interface}"))
        };
        let (name, version) = global("wl_compositor")?;
        let compositor = registry.bind(name, version.min(6), &qh, ());
        let (name, version) = global("xdg_wm_base")?;
        let wm_base = registry.bind(name, version.min(6), &qh, ());
        let (name, _) = global("wl_shm")?;
        let shm: WlShm = registry.bind(name, 1, &qh, ());
        let file = tempfile::tempfile()?;
        let bytes = WIDEST * TALLEST * 4;
        file.set_len(u64::try_from(bytes)?)?;
        let pool = shm.create_pool(file.as_fd(), bytes, &qh, ());
        let mut clients = Self {
            display,
            host,
            connection,
            queue,
            app,
            compositor,
            wm_base,
            pool,
        };
        clients.exchange()?;
        Ok(clients)
    }

    fn exchange(&mut self) -> anyhow::Result<()> {
        exchange(
            &mut self.display,
            &mut self.host,
            &self.connection,
            &mut self.queue,
            &mut self.app,
        )
    }

    /// Maps a toplevel and wraps it in the tile the shell would give it.
    pub fn open(&mut self, opening: Opening) -> anyhow::Result<Tile> {
        let qh = self.queue.handle();
        let index = self.app.toplevels.len();
        let surface = self.compositor.create_surface(&qh, ());
        let xdg_surface = self.wm_base.get_xdg_surface(&surface, &qh, index);
        let toplevel = xdg_surface.get_toplevel(&qh, index);
        toplevel.set_title(format!("window {index}"));
        toplevel.set_min_size(opening.min.0, opening.min.1);
        toplevel.set_max_size(opening.max.0, opening.max.1);
        surface.commit();
        self.app.toplevels.push(Toplevel {
            surface,
            xdg_surface,
            toplevel,
            size: opening.size,
            asked: None,
            serial: None,
            hung: false,
            open: true,
        });
        self.exchange()?;
        let server = self.host.opened.pop().context("no toplevel arrived")?;
        let window = Window::new_wayland_window(server.clone());
        self.host.windows.push(window.clone());
        self.respond();
        self.exchange()?;
        self.app.toplevels[index].hung = opening.hung;

        let surface = server.wl_surface().clone();
        let mut tile = Tile::new(
            WindowId::next(),
            window,
            surface.clone(),
            ResolvedRule {
                floating: opening.floating.then_some(true),
                ..ResolvedRule::default()
            },
            1.0,
            TITLEBAR,
        );
        let (min, max) = with_states(&surface, |states| {
            let mut cached = states.cached_state.get::<SurfaceCachedState>();
            (cached.current().min_size, cached.current().max_size)
        });
        tile.set_size_hints(min, max);
        Ok(tile)
    }

    /// The client of `tile` destroys its toplevel.
    pub fn close(&mut self, tile_surface: &WlSurface) -> anyhow::Result<()> {
        let Some(index) = self.index_of(tile_surface) else {
            return Ok(());
        };
        let toplevel = &mut self.app.toplevels[index];
        if std::mem::replace(&mut toplevel.open, false) {
            toplevel.toplevel.destroy();
            toplevel.xdg_surface.destroy();
            toplevel.surface.destroy();
        }
        self.exchange()
    }

    /// Every client that answers acks its last configure and draws the size it
    /// was given. Returns the acks for the shell.
    pub fn settle(&mut self) -> anyhow::Result<Vec<(WlSurface, Serial)>> {
        self.exchange()?;
        self.respond();
        self.exchange()?;
        Ok(std::mem::take(&mut self.host.acks))
    }

    fn index_of(&self, surface: &WlSurface) -> Option<usize> {
        self.host.windows.iter().position(|window| {
            window
                .toplevel()
                .is_some_and(|toplevel| toplevel.wl_surface() == surface)
        })
    }

    fn respond(&mut self) {
        let qh = self.queue.handle();
        for toplevel in &mut self.app.toplevels {
            if toplevel.hung || !toplevel.open {
                continue;
            }
            let Some(serial) = toplevel.serial.take() else {
                continue;
            };
            toplevel.xdg_surface.ack_configure(serial);
            if let Some((w, h)) = toplevel.asked.take().filter(|(w, h)| *w > 0 && *h > 0) {
                toplevel.size = (w, h);
            }
            let (w, h) = toplevel.size;
            let (w, h) = (w.clamp(1, WIDEST), h.clamp(1, TALLEST));
            let buffer =
                self.pool
                    .create_buffer(0, w, h, WIDEST * 4, wl_shm::Format::Argb8888, &qh, ());
            toplevel.surface.attach(Some(&buffer), 0, 0);
            toplevel.surface.damage_buffer(0, 0, w, h);
            toplevel.surface.commit();
            buffer.destroy();
        }
    }
}

fn exchange(
    display: &mut Display<Host>,
    host: &mut Host,
    connection: &Connection,
    queue: &mut EventQueue<App>,
    app: &mut App,
) -> anyhow::Result<()> {
    connection.flush()?;
    display.dispatch_clients(host)?;
    display.flush_clients()?;
    if let Some(guard) = queue.prepare_read() {
        // Nothing to read is an answer too.
        let _ = guard.read();
    }
    queue.dispatch_pending(app)?;
    if let Some(error) = connection.protocol_error() {
        anyhow::bail!("protocol error: {error}");
    }
    Ok(())
}

impl Dispatch<wl_registry::WlRegistry, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            app.globals.push((name, interface, version));
        }
    }
}

impl Dispatch<XdgSurface, usize> for App {
    fn event(
        app: &mut Self,
        _: &XdgSurface,
        event: xdg_surface::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            app.toplevels[*index].serial = Some(serial);
        }
    }
}

impl Dispatch<XdgToplevel, usize> for App {
    fn event(
        app: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event {
            app.toplevels[*index].asked = Some((width, height));
        }
    }
}

impl Dispatch<XdgWmBase, ()> for App {
    fn event(
        _: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

delegate_noop!(App: ignore WlCompositor);
delegate_noop!(App: ignore WlShm);
delegate_noop!(App: ignore WlShmPool);
delegate_noop!(App: ignore WlBuffer);
delegate_noop!(App: ignore ClientSurface);
