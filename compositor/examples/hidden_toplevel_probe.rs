//! Maps a toplevel, hides it with a null buffer and shows it again, the way
//! GTK, Qt and Chromium hide and show a dialog. It prints `shown` or `hidden`
//! after each step and waits for a line on stdin before the next one.

use std::{
    io::Write,
    os::fd::AsFd,
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_compositor::WlCompositor,
        wl_registry,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};

const DEFAULT_SIZE: (i32, i32) = (400, 300);
const BYTES_PER_PIXEL: i32 = 4;
/// How long the compositor may take to answer the initial commit.
const CONFIGURE_PATIENCE: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(10);

struct Probe {
    configures: u32,
    size: (i32, i32),
}

fn main() -> anyhow::Result<()> {
    let app_id = std::env::args()
        .nth(1)
        .context("usage: hidden_toplevel_probe <app id>")?;
    let connection = Connection::connect_to_env().context("no Wayland compositor to talk to")?;
    let (globals, mut queue) = registry_queue_init::<Probe>(&connection)?;
    let handle = queue.handle();
    let compositor: WlCompositor = globals.bind(&handle, 4..=6, ())?;
    let wm_base: XdgWmBase = globals.bind(&handle, 1..=6, ())?;
    let shm: WlShm = globals.bind(&handle, 1..=1, ())?;
    let surface = compositor.create_surface(&handle, ());
    let toplevel = wm_base
        .get_xdg_surface(&surface, &handle, ())
        .get_toplevel(&handle, ());
    let mut probe = Probe {
        configures: 0,
        size: DEFAULT_SIZE,
    };

    show(&mut queue, &mut probe, &shm, &surface, &toplevel, &app_id)?;
    step("shown")?;
    surface.attach(None, 0, 0);
    surface.commit();
    queue.roundtrip(&mut probe)?;
    step("hidden")?;
    show(&mut queue, &mut probe, &shm, &surface, &toplevel, &app_id)?;
    step("shown")?;
    Ok(())
}

/// The initial commit, the configure it gets, and the first buffer. Unmapping
/// discards the toplevel's attributes, so they are set each time.
fn show(
    queue: &mut EventQueue<Probe>,
    probe: &mut Probe,
    shm: &WlShm,
    surface: &WlSurface,
    toplevel: &XdgToplevel,
    app_id: &str,
) -> anyhow::Result<()> {
    toplevel.set_app_id(app_id.to_owned());
    toplevel.set_title(app_id.to_owned());
    surface.commit();
    let before = probe.configures;
    let deadline = Instant::now() + CONFIGURE_PATIENCE;
    while probe.configures == before {
        ensure!(Instant::now() < deadline, "no configure came");
        queue.roundtrip(probe)?;
        sleep(POLL);
    }
    draw(shm, surface, &queue.handle(), probe.size)?;
    queue.roundtrip(probe)?;
    Ok(())
}

/// Reports `state` and waits for the go-ahead.
fn step(state: &str) -> anyhow::Result<()> {
    println!("{state}");
    std::io::stdout().flush()?;
    std::io::stdin().read_line(&mut String::new())?;
    Ok(())
}

fn draw(
    shm: &WlShm,
    surface: &WlSurface,
    handle: &QueueHandle<Probe>,
    (width, height): (i32, i32),
) -> anyhow::Result<()> {
    let stride = width * BYTES_PER_PIXEL;
    let mut file = tempfile::tempfile()?;
    file.write_all(&vec![0x80; (stride * height) as usize])?;
    let pool = shm.create_pool(file.as_fd(), stride * height, handle, ());
    let buffer = pool.create_buffer(
        0,
        width,
        height,
        stride,
        wl_shm::Format::Argb8888,
        handle,
        (),
    );
    pool.destroy();
    surface.attach(Some(&buffer), 0, 0);
    surface.damage_buffer(0, 0, width, height);
    surface.commit();
    Ok(())
}

impl Dispatch<XdgSurface, ()> for Probe {
    fn event(
        probe: &mut Self,
        xdg_surface: &XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            probe.configures += 1;
        }
    }
}

impl Dispatch<XdgToplevel, ()> for Probe {
    fn event(
        probe: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event
            && width > 0
            && height > 0
        {
            probe.size = (width, height);
        }
    }
}

impl Dispatch<XdgWmBase, ()> for Probe {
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

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Probe {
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

delegate_noop!(Probe: ignore WlCompositor);
delegate_noop!(Probe: ignore WlShm);
delegate_noop!(Probe: ignore WlShmPool);
delegate_noop!(Probe: ignore WlBuffer);
delegate_noop!(Probe: ignore WlSurface);
