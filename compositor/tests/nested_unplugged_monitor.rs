//! Starts the compositor nested, takes its only monitor away, opens a window
//! and connects the monitor again. The window must appear, although its client
//! drew it only once. Needs a host Wayland display and the probes built first:
//! `cargo build --example hidden_toplevel_probe --example multi_monitor_probe &&
//! cargo test --test nested_unplugged_monitor -- --ignored`.

use std::{
    fs::{File, Permissions},
    io::{BufRead, BufReader},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Context, bail, ensure};

/// Never the user's own config.
const SCRATCH: &str = "/tmp/crownos-nested-unplugged";
const NESTED_SOCKET: &str = "wayland-1";
const STARTUP: Duration = Duration::from_secs(30);
const REAPPEARS: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(200);
const APP_ID: &str = "nested-unplugged-monitor-test";
/// No X11 bridge, so the nested session takes no X display.
const NO_X11_BRIDGE: &str = "/nonexistent/xwayland-satellite";
/// No session bus either, so the nested session never talks to the user's.
const NO_SESSION_BUS: &str = "unix:path=/nonexistent/bus";

struct KilledOnDrop(Child);

impl Drop for KilledOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_until(what: &str, limit: Duration, ready: impl Fn() -> bool) -> anyhow::Result<()> {
    let started = Instant::now();
    while started.elapsed() < limit {
        if ready() {
            return Ok(());
        }
        sleep(POLL);
    }
    bail!("timed out waiting for {what}")
}

/// Disconnects the monitor when `unplug` exists, and connects it again when
/// `replug` exists.
fn script(unplug: &Path, replug: &Path) -> String {
    format!(
        "0:wait@{},0:act@nested-disconnect 1,0:wait@{},0:act@nested-disconnect 1",
        unplug.display(),
        replug.display()
    )
}

#[test]
#[ignore = "needs a host Wayland display"]
fn a_window_opened_without_a_monitor_appears_on_the_next_one() -> anyhow::Result<()> {
    let host_runtime = std::env::var_os("XDG_RUNTIME_DIR").context("no XDG_RUNTIME_DIR")?;
    let host_display = std::env::var_os("WAYLAND_DISPLAY").context("no host display")?;
    let host_socket = Path::new(&host_runtime).join(host_display);

    let compositor = PathBuf::from(env!("CARGO_BIN_EXE_compositor"));
    let examples = compositor
        .parent()
        .context("the compositor binary has no directory")?
        .join("examples");
    for probe in ["hidden_toplevel_probe", "multi_monitor_probe"] {
        ensure!(
            examples.join(probe).exists(),
            "build the probe first: cargo build --example {probe}"
        );
    }

    let scratch = Path::new(SCRATCH).join(std::process::id().to_string());
    let runtime = scratch.join("run");
    let config = scratch.join("config");
    let frames = scratch.join("frames");
    for directory in [&runtime, &config, &frames] {
        std::fs::create_dir_all(directory)?;
    }
    std::fs::set_permissions(&runtime, Permissions::from_mode(0o700))?;
    std::fs::write(
        config.join("agents.ron"),
        format!(
            "(trusted_executables: [{:?}])\n",
            examples.join("multi_monitor_probe").display().to_string()
        ),
    )?;

    let log = scratch.join("compositor.log");
    let unplug = scratch.join("unplug");
    let replug = scratch.join("replug");
    let _compositor = KilledOnDrop(
        Command::new(&compositor)
            .env("CROWN_BACKEND", "winit")
            .env("CROWN_CONFIG_DIR", &config)
            .env("CROWN_DEBUG_FRAMES", &frames)
            .env("CROWN_DEBUG_SPIN", "1")
            .env("CROWN_DEBUG_SCRIPT", script(&unplug, &replug))
            .env("RUST_LOG", "info")
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("WAYLAND_DISPLAY", &host_socket)
            .env("WORKSPACE", "headless")
            .env("CROWN_XWAYLAND_SATELLITE", NO_X11_BRIDGE)
            .env("DBUS_SESSION_BUS_ADDRESS", NO_SESSION_BUS)
            .env_remove("CROWN_NESTED_OUTPUTS")
            .stdout(File::create(&log)?)
            .stderr(File::options().append(true).open(&log)?)
            .spawn()?,
    );
    let logged = |event: &str, count: usize| {
        std::fs::read_to_string(&log).is_ok_and(|text| text.matches(event).count() >= count)
    };
    let example = |name: &str| {
        let mut command = Command::new(examples.join(name));
        command
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("WAYLAND_DISPLAY", NESTED_SOCKET)
            .stderr(Stdio::null());
        command
    };
    let window_is_listed = || {
        example("multi_monitor_probe")
            .arg("placements")
            .output()
            .is_ok_and(|output| {
                String::from_utf8_lossy(&output.stdout).contains(&format!("app_id={APP_ID} "))
            })
    };

    wait_until("the nested socket", STARTUP, || {
        runtime.join(NESTED_SOCKET).exists()
    })?;
    File::create(&unplug)?;
    wait_until("the monitor to go", STARTUP, || {
        logged("nested output removed", 1)
    })?;

    let mut window = KilledOnDrop(
        example("hidden_toplevel_probe")
            .arg(APP_ID)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let mut drawn = String::new();
    BufReader::new(window.0.stdout.take().context("no probe stdout")?).read_line(&mut drawn)?;
    assert_eq!(drawn.trim(), "shown");
    ensure!(!window_is_listed(), "a window is listed with no monitor");

    File::create(&replug)?;
    wait_until("the monitor to come back", STARTUP, || {
        logged("nested output added", 2)
    })?;
    wait_until("the window to appear", REAPPEARS, window_is_listed)?;

    let _ = std::fs::remove_dir_all(&scratch);
    Ok(())
}
