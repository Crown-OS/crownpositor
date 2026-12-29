//! Starts the compositor nested and captures the cursor with buffers larger
//! than its image. Those must be refused, and one of the right size must get
//! the image. Needs a host Wayland display:
//! `cargo test --test nested_cursor_capture -- --ignored`.

use std::{
    os::{
        fd::AsFd,
        unix::{fs::PermissionsExt, net::UnixStream},
    },
    path::Path,
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_output::WlOutput,
        wl_pointer::WlPointer,
        wl_registry,
        wl_seat::WlSeat,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
    },
};
use wayland_protocols::ext::{
    image_capture_source::v1::client::{
        ext_image_capture_source_v1::ExtImageCaptureSourceV1,
        ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
    },
    image_copy_capture::v1::client::{
        ext_image_copy_capture_cursor_session_v1::ExtImageCopyCaptureCursorSessionV1,
        ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1, FailureReason},
        ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1,
        ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
    },
};

const NESTED_SOCKET: &str = "wayland-1";
const STARTUP: Duration = Duration::from_secs(30);
const PATIENCE: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(200);
const BYTES_PER_PIXEL: i32 = 4;

struct KilledOnDrop(Child);

impl Drop for KilledOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Answer {
    Ready,
    Failed(WEnum<FailureReason>),
}

#[derive(Default)]
struct Client {
    cursor_size: Option<(i32, i32)>,
    answer: Option<Answer>,
}

impl Client {
    fn wait_for<T>(
        &mut self,
        queue: &mut EventQueue<Self>,
        event: impl Fn(&mut Self) -> Option<T>,
    ) -> anyhow::Result<T> {
        let started = Instant::now();
        while started.elapsed() < PATIENCE {
            queue.roundtrip(self)?;
            if let Some(event) = event(self) {
                return Ok(event);
            }
        }
        anyhow::bail!("the compositor sent no event")
    }
}

#[test]
#[ignore = "needs a host Wayland display"]
fn a_cursor_frame_needs_a_buffer_of_the_cursors_size() -> anyhow::Result<()> {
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
    let shm: WlShm = globals.bind(&handle, 1..=1, ())?;
    let output: WlOutput = globals.bind(&handle, 1..=1, ())?;
    let seat: WlSeat = globals.bind(&handle, 1..=1, ())?;
    let sources: ExtOutputImageCaptureSourceManagerV1 = globals.bind(&handle, 1..=1, ())?;
    let captures: ExtImageCopyCaptureManagerV1 = globals.bind(&handle, 1..=1, ())?;
    let source = sources.create_source(&output, &handle, ());
    let pointer = seat.get_pointer(&handle, ());
    let session = captures
        .create_pointer_cursor_session(&source, &pointer, &handle, ())
        .get_capture_session(&handle, ());

    let mut client = Client::default();
    let (width, height) = client.wait_for(&mut queue, |client| client.cursor_size)?;
    let refused = Answer::Failed(WEnum::Value(FailureReason::BufferConstraints));
    for (size, expected) in [
        ((width + 1, height), refused),
        ((width, height + 1), refused),
        ((width, height), Answer::Ready),
    ] {
        let frame = session.create_frame(&handle, ());
        frame.attach_buffer(&shm_buffer(&shm, size, &handle)?);
        frame.damage_buffer(0, 0, size.0, size.1);
        frame.capture();
        let answer = client.wait_for(&mut queue, |client| client.answer.take())?;
        assert_eq!(answer, expected, "{size:?} for a {width}x{height} cursor");
        frame.destroy();
    }
    Ok(())
}

fn shm_buffer(
    shm: &WlShm,
    (width, height): (i32, i32),
    handle: &QueueHandle<Client>,
) -> anyhow::Result<WlBuffer> {
    let stride = width * BYTES_PER_PIXEL;
    let length = stride * height;
    let file = tempfile::tempfile()?;
    file.set_len(length as u64)?;
    let pool = shm.create_pool(file.as_fd(), length, handle, ());
    let format = wl_shm::Format::Argb8888;
    let buffer = pool.create_buffer(0, width, height, stride, format, handle, ());
    pool.destroy();
    Ok(buffer)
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
            client.cursor_size = Some((width as i32, height as i32));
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
        match event {
            ext_image_copy_capture_frame_v1::Event::Ready => client.answer = Some(Answer::Ready),
            ext_image_copy_capture_frame_v1::Event::Failed { reason } => {
                client.answer = Some(Answer::Failed(reason));
            }
            _ => {}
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
delegate_noop!(Client: ignore WlOutput);
delegate_noop!(Client: ignore WlSeat);
delegate_noop!(Client: ignore WlPointer);
delegate_noop!(Client: ignore ExtImageCopyCaptureCursorSessionV1);
delegate_noop!(Client: WlShmPool);
delegate_noop!(Client: ExtImageCaptureSourceV1);
delegate_noop!(Client: ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(Client: ExtImageCopyCaptureManagerV1);
