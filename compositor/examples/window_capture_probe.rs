//! Maps a window that draws on every frame callback, captures it through
//! `ext-image-copy-capture-v1` as fast as the compositor answers, and prints
//! what its frame callbacks did meanwhile and once the capture was over. It
//! first tries buffers larger than the window, and prints how many were refused.

use std::{
    os::fd::AsFd,
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop, event_created_child,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_callback::{self, WlCallback},
        wl_compositor::WlCompositor,
        wl_output::{self, WlOutput},
        wl_registry,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::{
    ext::{
        foreign_toplevel_list::v1::client::{
            ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
            ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
        },
        image_capture_source::v1::client::{
            ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
            ext_image_capture_source_v1::ExtImageCaptureSourceV1,
        },
        image_copy_capture::v1::client::{
            ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1, FailureReason},
            ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options},
            ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
        },
    },
    xdg::shell::client::{
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::XdgToplevel,
        xdg_wm_base::{self, XdgWmBase},
    },
};

const SIZE: (i32, i32) = (400, 300);
const BYTES_PER_PIXEL: i32 = 4;
const CAPTURE_TIME: Duration = Duration::from_secs(3);
/// Longer than a hidden window waits for a frame callback.
const AFTERWARDS: Duration = Duration::from_secs(3);
const PATIENCE: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Callbacks {
    count: u32,
    last_time: Option<u32>,
    /// Callbacks whose time was before that of the callback before.
    backwards: u32,
}

struct Window {
    surface: WlSurface,
    buffer: WlBuffer,
}

impl Window {
    fn draw(&self, handle: &QueueHandle<Probe>) {
        self.surface.frame(handle, ());
        self.surface.attach(Some(&self.buffer), 0, 0);
        self.surface.damage_buffer(0, 0, 32, 32);
        self.surface.commit();
    }
}

struct Probe {
    /// Apart from that of another probe that runs at the same time.
    app_id: String,
    window: Window,
    is_configured: bool,
    toplevel: Option<ExtForeignToplevelHandleV1>,
    callbacks: Callbacks,
    capture_size: Option<(i32, i32)>,
    captures: u32,
    /// Frames that failed because of the buffer.
    refused_buffers: u32,
    is_frame_over: bool,
    /// Of the output, in frames in 1000 seconds.
    refresh: i32,
}

impl Probe {
    fn wait_until(
        &mut self,
        queue: &mut EventQueue<Self>,
        what: &str,
        ready: impl Fn(&Self) -> bool,
    ) -> anyhow::Result<()> {
        let deadline = Instant::now() + PATIENCE;
        while !ready(self) {
            ensure!(Instant::now() < deadline, "no {what} came");
            queue.roundtrip(self)?;
        }
        Ok(())
    }

    /// Runs for `time` and returns the frame callbacks that came.
    fn count_callbacks(
        &mut self,
        queue: &mut EventQueue<Self>,
        time: Duration,
        mut between: impl FnMut(&mut Self),
    ) -> anyhow::Result<u32> {
        let before = self.callbacks.count;
        let started = Instant::now();
        while started.elapsed() < time {
            between(self);
            queue.roundtrip(self)?;
            std::thread::sleep(Duration::from_micros(200));
        }
        Ok(self.callbacks.count - before)
    }
}

fn main() -> anyhow::Result<()> {
    let connection = Connection::connect_to_env().context("no Wayland compositor to talk to")?;
    let (globals, mut queue) = registry_queue_init::<Probe>(&connection)?;
    let handle = queue.handle();
    let compositor: WlCompositor = globals.bind(&handle, 4..=6, ())?;
    let wm_base: XdgWmBase = globals.bind(&handle, 1..=6, ())?;
    let shm: WlShm = globals.bind(&handle, 1..=1, ())?;
    let _output: WlOutput = globals.bind(&handle, 1..=1, ())?;
    let _toplevels: ExtForeignToplevelListV1 = globals.bind(&handle, 1..=1, ())?;
    let sources: ExtForeignToplevelImageCaptureSourceManagerV1 =
        globals.bind(&handle, 1..=1, ())?;
    let captures: ExtImageCopyCaptureManagerV1 = globals.bind(&handle, 1..=1, ())?;

    let surface = compositor.create_surface(&handle, ());
    let xdg_toplevel = wm_base
        .get_xdg_surface(&surface, &handle, ())
        .get_toplevel(&handle, ());
    let app_id = format!("window-capture-probe-{}", std::process::id());
    xdg_toplevel.set_app_id(app_id.clone());
    xdg_toplevel.set_title(app_id.clone());
    surface.commit();
    let mut probe = Probe {
        app_id,
        window: Window {
            surface,
            buffer: shm_buffer(&shm, SIZE, &handle)?,
        },
        is_configured: false,
        toplevel: None,
        callbacks: Callbacks::default(),
        capture_size: None,
        captures: 0,
        refused_buffers: 0,
        is_frame_over: false,
        refresh: 0,
    };
    probe.wait_until(&mut queue, "configure", |probe| probe.is_configured)?;
    probe.window.draw(&handle);
    probe.wait_until(&mut queue, "toplevel handle", |probe| {
        probe.toplevel.is_some()
    })?;
    let toplevel = probe.toplevel.clone().context("no toplevel handle")?;

    let source = sources.create_source(&toplevel, &handle, ());
    let session = captures.create_session(&source, Options::empty(), &handle, ());
    probe.wait_until(&mut queue, "capture size", |probe| {
        probe.capture_size.is_some()
    })?;
    let size = probe.capture_size.context("no capture size")?;
    let capture_into = |buffer: &WlBuffer| {
        let frame = session.create_frame(&handle, ());
        frame.attach_buffer(buffer);
        frame.damage_buffer(0, 0, size.0, size.1);
        frame.capture();
    };
    for oversized in [(size.0 + 1, size.1), (size.0, size.1 + 1)] {
        capture_into(&shm_buffer(&shm, oversized, &handle)?);
        probe.wait_until(&mut queue, "answer to an oversized buffer", |probe| {
            probe.is_frame_over
        })?;
        probe.is_frame_over = false;
    }
    let buffer = shm_buffer(&shm, size, &handle)?;
    capture_into(&buffer);
    let captured = probe.count_callbacks(&mut queue, CAPTURE_TIME, |probe| {
        if std::mem::take(&mut probe.is_frame_over) {
            capture_into(&buffer);
        }
    })?;
    session.destroy();
    let afterwards = probe.count_callbacks(&mut queue, AFTERWARDS, |_| {})?;

    println!(
        "refused_buffers={} captures={} callbacks_while_captured={captured} refreshes={} callbacks_afterwards={afterwards} idle_seconds={} backwards={}",
        probe.refused_buffers,
        probe.captures,
        probe.refresh / 1000 * CAPTURE_TIME.as_secs() as i32,
        AFTERWARDS.as_secs(),
        probe.callbacks.backwards
    );
    Ok(())
}

fn shm_buffer(
    shm: &WlShm,
    (width, height): (i32, i32),
    handle: &QueueHandle<Probe>,
) -> anyhow::Result<WlBuffer> {
    let stride = width * BYTES_PER_PIXEL;
    let length = stride * height;
    let file = tempfile::tempfile()?;
    file.set_len(length as u64)?;
    let pool = shm.create_pool(file.as_fd(), length, handle, ());
    let format = wl_shm::Format::Xrgb8888;
    let buffer = pool.create_buffer(0, width, height, stride, format, handle, ());
    pool.destroy();
    Ok(buffer)
}

impl Dispatch<WlCallback, ()> for Probe {
    fn event(
        probe: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { callback_data } = event {
            let callbacks = &mut probe.callbacks;
            callbacks.count += 1;
            if callbacks.last_time.is_some_and(|last| callback_data < last) {
                callbacks.backwards += 1;
            }
            callbacks.last_time = Some(callback_data);
            probe.window.draw(handle);
        }
    }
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
            probe.is_configured = true;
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

impl Dispatch<ExtForeignToplevelListV1, ()> for Probe {
    fn event(
        _: &mut Self,
        _: &ExtForeignToplevelListV1,
        _: ext_foreign_toplevel_list_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    event_created_child!(Probe, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for Probe {
    fn event(
        probe: &mut Self,
        toplevel: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_handle_v1::Event::AppId { app_id } = event
            && app_id == probe.app_id
        {
            probe.toplevel = Some(toplevel.clone());
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for Probe {
    fn event(
        probe: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_image_copy_capture_session_v1::Event::BufferSize { width, height } = event {
            probe.capture_size = Some((width as i32, height as i32));
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for Probe {
    fn event(
        probe: &mut Self,
        frame: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_frame_v1::Event::Ready => probe.captures += 1,
            ext_image_copy_capture_frame_v1::Event::Failed {
                reason: WEnum::Value(FailureReason::BufferConstraints),
            } => probe.refused_buffers += 1,
            ext_image_copy_capture_frame_v1::Event::Failed { .. } => {}
            _ => return,
        }
        frame.destroy();
        probe.is_frame_over = true;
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

impl Dispatch<WlOutput, ()> for Probe {
    fn event(
        probe: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Mode { refresh, .. } = event {
            probe.refresh = refresh;
        }
    }
}

delegate_noop!(Probe: ignore XdgToplevel);
delegate_noop!(Probe: ignore WlShm);
delegate_noop!(Probe: ignore WlBuffer);
delegate_noop!(Probe: ignore WlSurface);
delegate_noop!(Probe: WlCompositor);
delegate_noop!(Probe: WlShmPool);
delegate_noop!(Probe: ExtForeignToplevelImageCaptureSourceManagerV1);
delegate_noop!(Probe: ExtImageCaptureSourceV1);
delegate_noop!(Probe: ExtImageCopyCaptureManagerV1);
