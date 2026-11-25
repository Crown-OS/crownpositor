//! Starts the compositor nested with a distro layer and a user directory, and checks what the
//! startup lists start: a session program that the user repeats starts one time, a disabled
//! session program does not start, and a missing session program is only a debug line.
//! Needs a host Wayland display:
//! `cargo test --test nested_session_startup -- --ignored`.

use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Context, bail, ensure};

const STARTUP: Duration = Duration::from_secs(60);
const SETTLE: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(200);
const NO_X11_BRIDGE: &str = "/nonexistent/xwayland-satellite";
const NO_SESSION_BUS: &str = "unix:path=/nonexistent/bus";
const MISSING_PROGRAM: &str = "/nonexistent/crownos-missing-program";

struct KilledOnDrop(Child);

impl Drop for KilledOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn write_marker_script(path: &Path, marker: &Path, word: &str) -> anyhow::Result<()> {
    std::fs::write(
        path,
        format!("#!/bin/sh\necho {word} >> {}\n", marker.display()),
    )?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn marker_lines(marker: &Path) -> Vec<String> {
    std::fs::read_to_string(marker)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
#[ignore = "needs a host Wayland display"]
fn session_entries_start_once_and_a_missing_program_is_quiet() -> anyhow::Result<()> {
    let host_runtime = std::env::var_os("XDG_RUNTIME_DIR").context("no XDG_RUNTIME_DIR")?;
    let host_display = std::env::var_os("WAYLAND_DISPLAY").context("no host display")?;
    let scratch = PathBuf::from(format!("/tmp/session-startup-{}", std::process::id()));
    let runtime = scratch.join("rt");
    let distro_layer = scratch.join("distro");
    let user_config = scratch.join("config");
    for directory in [&runtime, &distro_layer, &user_config] {
        std::fs::create_dir_all(directory)?;
    }
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700))?;

    let marker = scratch.join("marker");
    let probe = scratch.join("probe.sh");
    let disabled_probe = scratch.join("disabled-probe.sh");
    write_marker_script(&probe, &marker, "probe")?;
    write_marker_script(&disabled_probe, &marker, "disabled")?;
    std::fs::write(
        distro_layer.join("compositor.ron"),
        format!(
            "(session_startup: [{:?}, {MISSING_PROGRAM:?}, {:?}])",
            probe.display().to_string(),
            disabled_probe.display().to_string(),
        ),
    )?;
    std::fs::write(
        user_config.join("compositor.ron"),
        format!(
            "(startup: [{:?}], disabled_session_startup: [{:?}])",
            probe.display().to_string(),
            disabled_probe.display().to_string(),
        ),
    )?;

    let log = scratch.join("compositor.log");
    let compositor = KilledOnDrop(
        Command::new(env!("CARGO_BIN_EXE_compositor"))
            .env("CROWN_BACKEND", "winit")
            .env("CROWN_CONFIG_DIR", &user_config)
            .env("CROWN_CONFIG_LAYERS", &distro_layer)
            .env("XDG_RUNTIME_DIR", &runtime)
            .env(
                "WAYLAND_DISPLAY",
                Path::new(&host_runtime).join(host_display),
            )
            .env("WORKSPACE", "headless")
            .env("RUST_LOG", "info,compositor=debug")
            .env("CROWN_XWAYLAND_SATELLITE", NO_X11_BRIDGE)
            .env("DBUS_SESSION_BUS_ADDRESS", NO_SESSION_BUS)
            .stdout(std::fs::File::create(&log)?)
            .stderr(Stdio::null())
            .spawn()?,
    );

    let started = Instant::now();
    while marker_lines(&marker).is_empty() {
        if started.elapsed() > STARTUP {
            bail!("no startup program ran; see {}", log.display());
        }
        sleep(POLL);
    }
    sleep(SETTLE);
    drop(compositor);

    ensure!(
        marker_lines(&marker) == ["probe"],
        "the marker file has {:?}; see {}",
        marker_lines(&marker),
        log.display()
    );
    let log_text = std::fs::read_to_string(&log)?;
    let missing_lines: Vec<&str> = log_text
        .lines()
        .filter(|line| line.contains(MISSING_PROGRAM))
        .collect();
    ensure!(
        missing_lines
            .iter()
            .any(|line| line.contains("DEBUG") && line.contains("is not installed")),
        "no debug line for the missing program; see {}",
        log.display()
    );
    ensure!(
        !missing_lines.iter().any(|line| line.contains("WARN")),
        "the missing program gave a warning: {missing_lines:?}"
    );
    let _ = std::fs::remove_dir_all(&scratch);
    Ok(())
}
