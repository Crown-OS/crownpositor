//! Starts the compositor nested and stops it the way a system shutdown does, with `SIGTERM`: it
//! has to end by itself and take its X11 lock file with it. Needs a host Wayland display:
//! `cargo test --test nested_termination -- --ignored`.

use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};

const STARTUP: Duration = Duration::from_secs(60);
const SHUTDOWN: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(100);
const NO_SESSION_BUS: &str = "unix:path=/nonexistent/bus";

struct KilledOnDrop(Child);

impl Drop for KilledOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for<T>(
    limit: Duration,
    mut check: impl FnMut() -> anyhow::Result<Option<T>>,
) -> anyhow::Result<Option<T>> {
    let started = Instant::now();
    while started.elapsed() < limit {
        if let Some(value) = check()? {
            return Ok(Some(value));
        }
        sleep(POLL);
    }
    Ok(None)
}

/// The X11 lock file that `pid` holds.
fn lock_file_of(pid: u32) -> anyhow::Result<Option<PathBuf>> {
    for entry in std::fs::read_dir("/tmp")? {
        let path = entry?.path();
        let is_lock = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(".X") && name.ends_with("-lock"));
        if is_lock
            && std::fs::read_to_string(&path).is_ok_and(|holder| holder.trim() == pid.to_string())
        {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

#[test]
#[ignore = "needs a host Wayland display"]
fn a_termination_signal_ends_the_session_in_order() -> anyhow::Result<()> {
    let host_runtime = std::env::var_os("XDG_RUNTIME_DIR").context("no XDG_RUNTIME_DIR")?;
    let host_display = std::env::var_os("WAYLAND_DISPLAY").context("no host display")?;
    let scratch = PathBuf::from(format!("/tmp/termination-{}", std::process::id()));
    let runtime = scratch.join("rt");
    let config = scratch.join("config");
    for directory in [&runtime, &config] {
        std::fs::create_dir_all(directory)?;
    }
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700))?;

    let started = scratch.join("started");
    let program = scratch.join("program.sh");
    std::fs::write(
        &program,
        format!("#!/bin/sh\ntouch {}\n", started.display()),
    )?;
    // The compositor takes an X11 display only when the bridge passes its probe.
    let bridge = scratch.join("bridge.sh");
    std::fs::write(&bridge, "#!/bin/sh\nexit 0\n")?;
    for script in [&program, &bridge] {
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::write(
        config.join("compositor.ron"),
        format!("(session_startup: [], startup: [{program:?}])"),
    )?;

    let log = scratch.join("compositor.log");
    let mut compositor = KilledOnDrop(
        Command::new(env!("CARGO_BIN_EXE_compositor"))
            .env("CROWN_BACKEND", "winit")
            .env("CROWN_CONFIG_DIR", &config)
            .env("CROWN_CONFIG_LAYERS", scratch.join("no-distro-layer"))
            .env("XDG_RUNTIME_DIR", &runtime)
            .env(
                "WAYLAND_DISPLAY",
                Path::new(&host_runtime).join(host_display),
            )
            .env("WORKSPACE", "headless")
            .env("CROWN_XWAYLAND_SATELLITE", &bridge)
            .env("DBUS_SESSION_BUS_ADDRESS", NO_SESSION_BUS)
            .stdout(std::fs::File::create(&log)?)
            .stderr(Stdio::null())
            .spawn()?,
    );
    let pid = compositor.0.id();
    wait_for(STARTUP, || Ok(started.exists().then_some(())))?
        .with_context(|| format!("the session did not start; see {}", log.display()))?;
    let lock = lock_file_of(pid)?.context("no X11 lock file")?;

    let sent = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()?;
    ensure!(sent.success(), "no signal sent");
    let status: ExitStatus = wait_for(SHUTDOWN, || Ok(compositor.0.try_wait()?))?
        .with_context(|| format!("still running; see {}", log.display()))?;

    ensure!(status.success(), "ended with {status}");
    ensure!(!lock.exists(), "{} stays behind", lock.display());
    let _ = std::fs::remove_dir_all(&scratch);
    Ok(())
}
