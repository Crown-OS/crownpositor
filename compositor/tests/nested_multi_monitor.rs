//! Starts the compositor nested with two outputs and checks where windows
//! map. Needs a host Wayland display and the probe example built first:
//! `cargo build --example multi_monitor_probe && cargo test --test nested_multi_monitor -- --ignored`.

use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Context, bail, ensure};

const NESTED_SOCKET: &str = "wayland-1";
const STARTUP: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(200);
const APP_ID: &str = "nested-multi-monitor-test";

struct KilledOnDrop(Child);

impl Drop for KilledOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Session {
    runtime: PathBuf,
    probe: PathBuf,
    _compositor: KilledOnDrop,
    _scratch: tempfile::TempDir,
}

impl Session {
    fn probe(&self) -> Command {
        let mut command = Command::new(&self.probe);
        command
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env("WAYLAND_DISPLAY", NESTED_SOCKET)
            .env_remove("WORKSPACE")
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        command
    }

    fn wait_for_window(&self, app_id: &str, monitor: &str) -> anyhow::Result<String> {
        let expected = format!("app_id={app_id} output={monitor} ");
        wait_until(&expected, || {
            let placement = self.probe().arg("placements").output().ok()?;
            String::from_utf8_lossy(&placement.stdout)
                .lines()
                .find(|line| line.contains(&expected))
                .map(str::to_owned)
        })
    }

    fn move_window(&self, app_id: &str, monitor: &str) -> anyhow::Result<String> {
        let moved = self.probe().args(["move", app_id, monitor]).output()?;
        ensure!(moved.status.success(), "move to {monitor} failed");
        self.wait_for_window(app_id, monitor)
    }

    fn animate(&self) -> anyhow::Result<KilledOnDrop> {
        Ok(KilledOnDrop(
            self.probe()
                .args(["spawn", "1", "--app-id", APP_ID, "--animate"])
                .stdout(std::fs::File::create(self.runtime.join("animation.log"))?)
                .spawn()?,
        ))
    }

    fn frames(&self) -> std::io::Result<usize> {
        Ok(std::fs::read_to_string(self.runtime.join("animation.log"))?
            .lines()
            .filter(|line| *line == "frame 0")
            .count())
    }
}

fn wait_until<T>(what: &str, mut ready: impl FnMut() -> Option<T>) -> anyhow::Result<T> {
    let started = Instant::now();
    while started.elapsed() < STARTUP {
        if let Some(value) = ready() {
            return Ok(value);
        }
        sleep(POLL);
    }
    bail!("timed out waiting for {what}")
}

fn start_session() -> anyhow::Result<Session> {
    let host_runtime = std::env::var_os("XDG_RUNTIME_DIR").context("no XDG_RUNTIME_DIR")?;
    let host_display = std::env::var_os("WAYLAND_DISPLAY").context("no host display")?;
    let host_socket = Path::new(&host_runtime).join(host_display);

    let compositor = PathBuf::from(env!("CARGO_BIN_EXE_compositor"));
    let probe = compositor
        .parent()
        .context("the compositor binary has no directory")?
        .join("examples/multi_monitor_probe");
    ensure!(
        probe.exists(),
        "build the probe first: cargo build --example multi_monitor_probe"
    );

    let scratch = tempfile::tempdir()?;
    let runtime = scratch.path().join("run");
    let config = scratch.path().join("config");
    std::fs::create_dir_all(&runtime)?;
    std::fs::create_dir_all(&config)?;
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700))?;
    std::fs::write(
        config.join("agents.ron"),
        format!(
            "(trusted_executables: [{:?}])\n",
            probe.display().to_string()
        ),
    )?;

    let compositor = KilledOnDrop(
        Command::new(&compositor)
            .env("CROWN_BACKEND", "winit")
            .env("CROWN_NESTED_OUTPUTS", "2")
            .env("CROWN_CONFIG_DIR", &config)
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("WAYLAND_DISPLAY", &host_socket)
            .env_remove("CROWN_NESTED_NAMES")
            .env_remove("CROWN_NESTED_EDID")
            .env_remove("WORKSPACE")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    wait_until("the nested socket", || {
        runtime.join(NESTED_SOCKET).exists().then_some(())
    })?;

    Ok(Session {
        runtime,
        probe,
        _compositor: compositor,
        _scratch: scratch,
    })
}

#[test]
#[ignore = "needs a host Wayland display"]
fn windows_map_on_the_first_nested_output() -> anyhow::Result<()> {
    let session = start_session()?;
    let _windows = KilledOnDrop(
        session
            .probe()
            .args(["spawn", "2", "--app-id", APP_ID])
            .spawn()?,
    );
    let placements = wait_until("both windows to map", || {
        let output = session.probe().arg("placements").output().ok()?;
        let lines: Vec<String> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| line.contains(&format!("app_id={APP_ID} ")))
            .map(str::to_owned)
            .collect();
        (lines.len() == 2).then_some(lines)
    })?;

    for line in &placements {
        assert!(line.contains(" output=winit-1 "), "{line}");
    }
    Ok(())
}

#[test]
#[ignore = "needs a host Wayland display"]
fn a_window_keeps_drawing_after_moving_between_equal_outputs() -> anyhow::Result<()> {
    let session = start_session()?;
    let _window = session.animate()?;
    session.wait_for_window(APP_ID, "winit-1")?;
    for (step, monitor) in ["winit-1", "winit-2", "winit-1"].into_iter().enumerate() {
        if step != 0 {
            session.move_window(APP_ID, monitor)?;
        }
        // Count only frames after the move animation. A hidden window gets
        // at most one callback per second.
        sleep(Duration::from_secs(1));
        let before = session.frames()?;
        sleep(Duration::from_secs(2));
        let frames = session.frames()?.saturating_sub(before);
        println!("{monitor} delivered {frames} callbacks in two seconds");
        ensure!(frames > 5, "the window stopped drawing on {monitor}");
    }
    Ok(())
}

#[test]
#[ignore = "needs a host Wayland display"]
fn a_tiled_window_receives_callbacks_during_a_resize_on_another_output() -> anyhow::Result<()> {
    const NEIGHBOR: &str = "nested-tile-neighbor";
    let session = start_session()?;
    for monitor in ["winit-1", "winit-2"] {
        let mode = session.probe().args(["mode", monitor, "tiling"]).output()?;
        ensure!(mode.status.success(), "cannot enable tiling on {monitor}");
    }
    let _neighbor = KilledOnDrop(
        session
            .probe()
            .args(["spawn", "1", "--app-id", NEIGHBOR])
            .spawn()?,
    );
    session.wait_for_window(NEIGHBOR, "winit-1")?;
    session.move_window(NEIGHBOR, "winit-2")?;
    let _window = session.animate()?;
    let initial = session.wait_for_window(APP_ID, "winit-1")?;
    wait_until("initial callbacks", || {
        (session.frames().ok()? >= 10).then_some(())
    })?;

    let moved = session.move_window(APP_ID, "winit-2")?;
    fn window_size(line: &str) -> anyhow::Result<&str> {
        line.split_whitespace()
            .find_map(|field| field.strip_prefix("rect="))
            .and_then(|rect| rect.rsplit_once(','))
            .map(|(_, size)| size)
            .context("missing window size")
    }
    ensure!(
        window_size(&moved)? != window_size(&initial)?,
        "window did not resize"
    );
    // The resize effect can last over half a second. The client needs
    // callbacks while it is active to supply a frame at the new size.
    let before = session.frames()?;
    sleep(Duration::from_millis(300));
    let frames = session.frames()?.saturating_sub(before);
    println!("received {frames} callbacks while resizing");
    ensure!(frames >= 2, "frame callbacks stalled during resize");
    Ok(())
}
