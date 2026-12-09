//! Starts the compositor nested, maps a toplevel, hides it with a null buffer
//! and shows it again. The hidden window must leave the window list, and the
//! shown one must come back. Needs a host Wayland display and the probes built
//! first:
//! `cargo build --example hidden_toplevel_probe --example multi_monitor_probe &&
//! cargo test --test nested_hidden_toplevel -- --ignored`.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Context, bail, ensure};

/// Never the user's own config.
const SCRATCH: &str = "/tmp/crownos-nested-hidden";
const NESTED_SOCKET: &str = "wayland-1";
const STARTUP: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(200);
const APP_ID: &str = "nested-hidden-toplevel-test";

struct KilledOnDrop(Child);

impl Drop for KilledOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Session {
    runtime: PathBuf,
    examples: PathBuf,
}

impl Session {
    fn example(&self, name: &str) -> Command {
        let mut command = Command::new(self.examples.join(name));
        command
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env("WAYLAND_DISPLAY", NESTED_SOCKET)
            .stderr(Stdio::null());
        command
    }

    fn mapped_windows(&self) -> anyhow::Result<usize> {
        let output = self
            .example("multi_monitor_probe")
            .arg("placements")
            .output()?;
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| line.contains(&format!("app_id={APP_ID} ")))
            .count())
    }

    fn wait_for_windows(&self, count: usize) -> anyhow::Result<()> {
        wait_until(&format!("{count} mapped windows"), || {
            (self.mapped_windows().ok()? == count).then_some(())
        })
    }
}

/// The probe's next report, after the go-ahead for the step that makes it.
struct Steps {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Steps {
    fn report(&mut self) -> anyhow::Result<String> {
        let mut line = String::new();
        self.output.read_line(&mut line)?;
        Ok(line.trim().to_owned())
    }

    fn next(&mut self) -> anyhow::Result<String> {
        writeln!(self.input)?;
        self.report()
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

#[test]
#[ignore = "needs a host Wayland display"]
fn a_toplevel_hidden_with_a_null_buffer_leaves_and_comes_back() -> anyhow::Result<()> {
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
    std::fs::create_dir_all(&runtime)?;
    std::fs::create_dir_all(&config)?;
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700))?;
    std::fs::write(
        config.join("agents.ron"),
        format!(
            "(trusted_executables: [{:?}])\n",
            examples.join("multi_monitor_probe").display().to_string()
        ),
    )?;

    let _compositor = KilledOnDrop(
        Command::new(&compositor)
            .env("CROWN_BACKEND", "winit")
            .env("CROWN_CONFIG_DIR", &config)
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("WAYLAND_DISPLAY", &host_socket)
            .env_remove("CROWN_NESTED_OUTPUTS")
            .env_remove("WORKSPACE")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    wait_until("the nested socket", || {
        runtime.join(NESTED_SOCKET).exists().then_some(())
    })?;

    let session = Session { runtime, examples };
    let mut window = KilledOnDrop(
        session
            .example("hidden_toplevel_probe")
            .arg(APP_ID)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let mut steps = Steps {
        input: window.0.stdin.take().context("no probe stdin")?,
        output: BufReader::new(window.0.stdout.take().context("no probe stdout")?),
    };

    assert_eq!(steps.report()?, "shown");
    session.wait_for_windows(1)?;
    assert_eq!(steps.next()?, "hidden");
    session.wait_for_windows(0)?;
    assert_eq!(steps.next()?, "shown", "the hidden window got a configure");
    session.wait_for_windows(1)?;

    let _ = std::fs::remove_dir_all(&scratch);
    Ok(())
}
