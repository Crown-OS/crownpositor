//! Starts the compositor nested and captures two windows that draw on every
//! frame callback, one on the shown workspace and one on a hidden one. The
//! captures must not give the windows frame callback times of another clock, nor
//! drive them past the refresh rate, and must refuse a buffer larger than the
//! window. Needs a host Wayland display and the probe built first:
//! `cargo build --example window_capture_probe &&
//! cargo test --test nested_window_capture -- --ignored`.

use std::{
    collections::HashMap,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};

const PROBE: &str = "window_capture_probe";
const NESTED_SOCKET: &str = "wayland-1";
const STARTUP: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(200);

struct KilledOnDrop(Child);

impl Drop for KilledOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(probe: &Path, runtime: &Path, workspace: &str) -> std::io::Result<Child> {
    Command::new(probe)
        .env("XDG_RUNTIME_DIR", runtime)
        .env("WAYLAND_DISPLAY", NESTED_SOCKET)
        .env("WORKSPACE", workspace)
        .stdout(Stdio::piped())
        .spawn()
}

/// The probe's `name=count` pairs.
fn report(probe: Child) -> anyhow::Result<HashMap<String, u32>> {
    let output = probe.wait_with_output()?;
    ensure!(output.status.success(), "the probe failed: {output:?}");
    let report = String::from_utf8(output.stdout)?;
    println!("{report}");
    report
        .split_whitespace()
        .map(|pair| {
            let (name, count) = pair.split_once('=').context("no count")?;
            Ok((name.to_owned(), count.parse()?))
        })
        .collect()
}

#[test]
#[ignore = "needs a host Wayland display"]
fn a_captured_window_keeps_its_frame_callbacks() -> anyhow::Result<()> {
    let host_runtime = std::env::var_os("XDG_RUNTIME_DIR").context("no XDG_RUNTIME_DIR")?;
    let host_display = std::env::var_os("WAYLAND_DISPLAY").context("no host display")?;
    let compositor = PathBuf::from(env!("CARGO_BIN_EXE_compositor"));
    let probe = compositor
        .parent()
        .context("the compositor binary has no directory")?
        .join("examples")
        .join(PROBE);
    ensure!(
        probe.exists(),
        "build the probe first: cargo build --example {PROBE}"
    );

    let scratch = tempfile::tempdir()?;
    let runtime = scratch.path().join("run");
    let config = scratch.path().join("config");
    std::fs::create_dir_all(&runtime)?;
    std::fs::create_dir_all(&config)?;
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700))?;
    let _compositor = KilledOnDrop(
        Command::new(&compositor)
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
    while !runtime.join(NESTED_SOCKET).exists() {
        ensure!(started.elapsed() < STARTUP, "no nested socket");
        sleep(POLL);
    }

    // One after the other: a slow machine captures two at once below the refresh rate.
    let shown = report(start(&probe, &runtime, "1")?)?;
    let hidden = report(start(&probe, &runtime, "3")?)?;
    // A final capture callback may still be in flight when the session ends.
    assert!(
        hidden["callbacks_afterwards"] <= hidden["idle_seconds"] + 1,
        "a hidden window must return to at most one callback per second"
    );
    for report in [shown, hidden] {
        assert_eq!(report["backwards"], 0, "frame callback times go forward");
        assert_eq!(report["refused_buffers"], 2, "one too wide, one too tall");
        assert!(report["captures"] > 1, "the window was captured");
        assert!(
            report["callbacks_while_captured"] <= report["refreshes"] * 5 / 4,
            "a capture must not drive the window faster than its output"
        );
        assert!(
            report["callbacks_afterwards"] > 0,
            "the window still gets frame callbacks once the capture is over"
        );
    }
    Ok(())
}
