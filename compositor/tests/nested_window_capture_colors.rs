//! Starts the compositor nested, maps a grey window whose pixels are linear
//! light, and captures it on its own. The captured pixels must be converted to
//! SDR, as they are on screen. Needs a host Wayland display:
//! `cargo test --test nested_window_capture_colors -- --ignored`.

use std::{
    fs::File,
    os::{
        fd::AsFd,
        unix::{
            fs::{FileExt, PermissionsExt},
            net::UnixStream,
        },
    },
    path::Path,
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, delegate_noop, event_created_child,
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
use wayland_protocols::{
    ext::{
        foreign_toplevel_list::v1::client::{
            ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1,
            ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
        },
        image_capture_source::v1::client::{
            ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
            ext_image_capture_source_v1::ExtImageCaptureSourceV1,
        },
        image_copy_capture::v1::client::{
            ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
            ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options},
            ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
        },
    },
    wp::color_management::v1::client::{
        wp_color_management_surface_v1::WpColorManagementSurfaceV1,
        wp_color_manager_v1::{Primaries, RenderIntent, TransferFunction, WpColorManagerV1},
        wp_image_description_creator_params_v1::WpImageDescriptionCreatorParamsV1,
        wp_image_description_v1::{self, WpImageDescriptionV1},
    },
    xdg::shell::client::{
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::XdgToplevel,
        xdg_wm_base::{self, XdgWmBase},
    },
};

const NESTED_SOCKET: &str = "wayland-1";
const STARTUP: Duration = Duration::from_secs(30);
/// Longer than a window takes to open.
const PATIENCE: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(200);
const SIZE: (i32, i32) = (400, 300);
const BYTES_PER_PIXEL: i32 = 4;
const LINEAR_GREY: u8 = 128;
/// The same light in the `gamma22` encoding of SDR.
const SDR_GREY: u8 = 186;

struct KilledOnDrop(Child);

impl Drop for KilledOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Default)]
struct Client {
    is_configured: bool,
    is_described: bool,
    toplevel: Option<ExtForeignToplevelHandleV1>,
    capture_size: Option<(i32, i32)>,
    is_captured: bool,
}

impl Client {
    fn wait_until(
        &mut self,
        queue: &mut EventQueue<Self>,
        what: &str,
        ready: impl Fn(&Self) -> bool,
    ) -> anyhow::Result<()> {
        let started = Instant::now();
        while !ready(self) {
            ensure!(started.elapsed() < PATIENCE, "no {what} came");
            queue.roundtrip(self)?;
        }
        Ok(())
    }
}

#[test]
#[ignore = "needs a host Wayland display"]
fn a_captured_window_is_converted_to_sdr() -> anyhow::Result<()> {
    let host_runtime = std::env::var_os("XDG_RUNTIME_DIR").context("no XDG_RUNTIME_DIR")?;
    let host_display = std::env::var_os("WAYLAND_DISPLAY").context("no host display")?;
    let scratch = tempfile::tempdir()?;
    let runtime = scratch.path().join("run");
    let config = scratch.path().join("config");
    std::fs::create_dir_all(&runtime)?;
    std::fs::create_dir_all(&config)?;
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700))?;
    let _compositor = KilledOnDrop(
        Command::new(env!("CARGO_BIN_EXE_compositor"))
            .env("CROWN_BACKEND", "winit")
            .env("CROWN_CONFIG_DIR", &config)
            .env("XDG_RUNTIME_DIR", &runtime)
            .env(
                "WAYLAND_DISPLAY",
                Path::new(&host_runtime).join(host_display),
            )
            .env_remove("CROWN_NESTED_OUTPUTS")
            .env_remove("WORKSPACE")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let started = Instant::now();
    let stream = loop {
        if let Ok(stream) = UnixStream::connect(runtime.join(NESTED_SOCKET)) {
            break stream;
        }
        ensure!(started.elapsed() < STARTUP, "no nested socket");
        sleep(POLL);
    };

    let connection = Connection::from_socket(stream)?;
    let (globals, mut queue) = registry_queue_init::<Client>(&connection)?;
    let handle = queue.handle();
    let compositor: WlCompositor = globals.bind(&handle, 4..=6, ())?;
    let wm_base: XdgWmBase = globals.bind(&handle, 1..=6, ())?;
    let shm: WlShm = globals.bind(&handle, 1..=1, ())?;
    let colors: WpColorManagerV1 = globals.bind(&handle, 1..=1, ())?;
    let _toplevels: ExtForeignToplevelListV1 = globals.bind(&handle, 1..=1, ())?;
    let sources: ExtForeignToplevelImageCaptureSourceManagerV1 =
        globals.bind(&handle, 1..=1, ())?;
    let captures: ExtImageCopyCaptureManagerV1 = globals.bind(&handle, 1..=1, ())?;

    let mut client = Client::default();
    let creator = colors.create_parametric_creator(&handle, ());
    creator.set_tf_named(TransferFunction::ExtLinear);
    creator.set_primaries_named(Primaries::Srgb);
    let description = creator.create(&handle, ());
    client.wait_until(&mut queue, "image description", |client| {
        client.is_described
    })?;

    let surface = compositor.create_surface(&handle, ());
    let _window = wm_base
        .get_xdg_surface(&surface, &handle, ())
        .get_toplevel(&handle, ());
    colors
        .get_surface(&surface, &handle, ())
        .set_image_description(&description, RenderIntent::Perceptual);
    surface.commit();
    client.wait_until(&mut queue, "configure", |client| client.is_configured)?;
    let (pixels, window_buffer) = shm_buffer(&shm, SIZE, &handle)?;
    let length = (SIZE.0 * SIZE.1 * BYTES_PER_PIXEL) as usize;
    pixels.write_all_at(&vec![LINEAR_GREY; length], 0)?;
    let draw = || {
        surface.attach(Some(&window_buffer), 0, 0);
        surface.damage_buffer(0, 0, SIZE.0, SIZE.1);
        surface.commit();
    };
    draw();
    client.wait_until(&mut queue, "toplevel handle", |client| {
        client.toplevel.is_some()
    })?;

    let toplevel = client.toplevel.clone().context("no toplevel handle")?;
    let source = sources.create_source(&toplevel, &handle, ());
    let session = captures.create_session(&source, Options::empty(), &handle, ());
    client.wait_until(&mut queue, "capture size", |client| {
        client.capture_size.is_some()
    })?;
    let size = client.capture_size.context("no capture size")?;
    let (captured, capture_buffer) = shm_buffer(&shm, size, &handle)?;
    let center = (size.1 / 2 * size.0 + size.0 / 2) * BYTES_PER_PIXEL;
    let started = Instant::now();
    loop {
        draw();
        let frame = session.create_frame(&handle, ());
        frame.attach_buffer(&capture_buffer);
        frame.damage_buffer(0, 0, size.0, size.1);
        frame.capture();
        client.wait_until(&mut queue, "captured frame", |client| client.is_captured)?;
        client.is_captured = false;
        frame.destroy();

        let mut pixel = [0; 3];
        captured.read_exact_at(&mut pixel, center as u64)?;
        if pixel == [SDR_GREY; 3] {
            return Ok(());
        }
        ensure!(
            started.elapsed() < PATIENCE,
            "the window was captured as {pixel:?}, not as {SDR_GREY}"
        );
    }
}

fn shm_buffer(
    shm: &WlShm,
    (width, height): (i32, i32),
    handle: &QueueHandle<Client>,
) -> anyhow::Result<(File, WlBuffer)> {
    let stride = width * BYTES_PER_PIXEL;
    let length = stride * height;
    let file = tempfile::tempfile()?;
    file.set_len(length as u64)?;
    let pool = shm.create_pool(file.as_fd(), length, handle, ());
    let format = wl_shm::Format::Xrgb8888;
    let buffer = pool.create_buffer(0, width, height, stride, format, handle, ());
    pool.destroy();
    Ok((file, buffer))
}

impl Dispatch<XdgSurface, ()> for Client {
    fn event(
        client: &mut Self,
        xdg_surface: &XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            client.is_configured = true;
        }
    }
}

impl Dispatch<XdgWmBase, ()> for Client {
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

impl Dispatch<WpImageDescriptionV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &WpImageDescriptionV1,
        event: wp_image_description_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_image_description_v1::Event::Ready { .. } = event {
            client.is_described = true;
        }
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } = event {
            client.toplevel = Some(toplevel);
        }
    }

    event_created_child!(Client, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_image_copy_capture_session_v1::Event::BufferSize { width, height } = event {
            client.capture_size = Some((width as i32, height as i32));
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_image_copy_capture_frame_v1::Event::Ready = event {
            client.is_captured = true;
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Client {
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

delegate_noop!(Client: ignore WlShm);
delegate_noop!(Client: ignore WlBuffer);
delegate_noop!(Client: ignore WlSurface);
delegate_noop!(Client: ignore XdgToplevel);
delegate_noop!(Client: ignore WpColorManagerV1);
delegate_noop!(Client: ignore ExtForeignToplevelHandleV1);
delegate_noop!(Client: WlCompositor);
delegate_noop!(Client: WlShmPool);
delegate_noop!(Client: WpColorManagementSurfaceV1);
delegate_noop!(Client: WpImageDescriptionCreatorParamsV1);
delegate_noop!(Client: ExtForeignToplevelImageCaptureSourceManagerV1);
delegate_noop!(Client: ExtImageCaptureSourceV1);
delegate_noop!(Client: ExtImageCopyCaptureManagerV1);
