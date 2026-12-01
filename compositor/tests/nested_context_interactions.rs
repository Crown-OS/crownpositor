//! Starts the compositor nested and checks version 3 of `crownos_context_v1`:
//! a keybind action, the workspace switch and the focus change it causes,
//! all with the user as origin; a clipboard selection with its mime types;
//! and injected keys counted in `injected_activity`, never in
//! `input_activity`.
//!
//! The nested session has no input device, so the compositor's own debug
//! script runs the keybind actions, the way a bound chord runs them. Needs a
//! host Wayland display and the probes built first:
//! `cargo build --example context_interactions_probe --example multi_monitor_probe &&
//! cargo test --test nested_context_interactions -- --ignored`.

use std::{
    io::{BufRead as _, BufReader, Write as _},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{Receiver, channel},
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Context, bail, ensure};

const STARTUP: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(200);
const APP_ID: &str = "nested-interactions-test";
/// No X11 bridge, so the nested session takes no X display.
const NO_X11_BRIDGE: &str = "/nonexistent/xwayland-satellite";
/// No session bus either, so the nested session never talks to the user's.
const NO_SESSION_BUS: &str = "unix:path=/nonexistent/bus";
/// The keybind actions, in seconds after the test creates `ready`: the first
/// one opens a new workspace and takes focus from the window, the others go
/// back and forth.
fn script(ready: &Path) -> String {
    format!(
        "0:wait@{},1:act@create-workspace,3:act@workspace 0,5:act@workspace prev",
        ready.display()
    )
}

struct KilledOnDrop(Child);

impl Drop for KilledOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The interactions probe and the lines it printed so far.
struct Probe {
    _child: KilledOnDrop,
    stdin: ChildStdin,
    lines: Receiver<String>,
    heard: Vec<String>,
}

impl Probe {
    fn wait_for(&mut self, wanted: impl Fn(&str) -> bool, what: &str) -> anyhow::Result<()> {
        let started = Instant::now();
        while started.elapsed() < STARTUP {
            self.heard.extend(self.lines.try_iter());
            if self.heard.iter().any(|line| wanted(line)) {
                return Ok(());
            }
            sleep(POLL);
        }
        bail!("the probe never printed {what}: {:?}", self.heard)
    }

    fn send(&mut self, command: &str) -> anyhow::Result<()> {
        writeln!(self.stdin, "{command}")?;
        Ok(())
    }
}

fn grants(probe: &Path) -> String {
    format!(
        "(ask_on_first_use: false, host_default: Deny, migrated_agents: true, grants: {{{:?}: (scopes: [Metadata, Text], expires: Never)}})\n",
        format!("exe:{}", probe.display())
    )
}

fn nested_socket(runtime: &Path) -> anyhow::Result<String> {
    let started = Instant::now();
    loop {
        let found = std::fs::read_dir(runtime)?
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .find(|name| name.starts_with("wayland-") && !name.ends_with(".lock"));
        if let Some(socket) = found {
            return Ok(socket);
        }
        if started.elapsed() > STARTUP {
            bail!("the nested compositor did not start");
        }
        sleep(POLL);
    }
}

fn client(program: &Path, runtime: &Path, socket: &str, config: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .env("XDG_RUNTIME_DIR", runtime)
        .env("WAYLAND_DISPLAY", socket)
        .env("CROWN_CONFIG_DIR", config)
        .env_remove("WORKSPACE")
        .env_remove("LD_LIBRARY_PATH")
        .env_remove("LD_PRELOAD")
        .stderr(Stdio::null());
    command
}

fn typed_count(line: &str, prefix: &str) -> Option<u32> {
    line.strip_prefix(prefix)?.parse().ok()
}

#[test]
#[ignore = "needs a host Wayland display and the context_interactions_probe example"]
fn interactions_name_their_origin_and_injected_keys_count_apart() -> anyhow::Result<()> {
    let compositor = PathBuf::from(env!("CARGO_BIN_EXE_compositor"));
    let examples = compositor
        .parent()
        .context("the compositor binary has no directory")?
        .join("examples");
    let built_probe = examples.join("context_interactions_probe");
    let window_probe = examples.join("multi_monitor_probe");
    ensure!(
        built_probe.exists() && window_probe.exists(),
        "build the probes first: cargo build --example context_interactions_probe --example multi_monitor_probe"
    );
    let host_runtime = std::env::var_os("XDG_RUNTIME_DIR").context("no XDG_RUNTIME_DIR")?;
    let host_display = std::env::var_os("WAYLAND_DISPLAY").context("no host display")?;

    let scratch_directory = tempfile::tempdir()?;
    let scratch = scratch_directory.path();
    let ready = scratch.join("ready");
    let runtime = scratch.join("rt");
    let config = scratch.join("config");
    let frames = scratch.join("frames");
    for directory in [&runtime, &config, &frames] {
        std::fs::create_dir_all(directory)?;
    }
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700))?;
    let probe_path = scratch.join("context-interactions-probe");
    std::fs::copy(&built_probe, &probe_path)?;
    std::fs::write(config.join("context_access.ron"), grants(&probe_path))?;

    let _compositor = KilledOnDrop(
        Command::new(&compositor)
            .env("CROWN_BACKEND", "winit")
            .env("CROWN_CONFIG_DIR", &config)
            .env("XDG_RUNTIME_DIR", &runtime)
            .env(
                "WAYLAND_DISPLAY",
                Path::new(&host_runtime).join(host_display),
            )
            .env("WORKSPACE", "headless")
            .env("CROWN_XWAYLAND_SATELLITE", NO_X11_BRIDGE)
            .env("DBUS_SESSION_BUS_ADDRESS", NO_SESSION_BUS)
            .env("CROWN_DEBUG_FRAMES", &frames)
            .env("CROWN_DEBUG_SPIN", "1")
            .env("CROWN_DEBUG_SCRIPT", script(&ready))
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(scratch.join("compositor.log"))?)
            .spawn()?,
    );
    let socket = nested_socket(&runtime)?;

    let _window = KilledOnDrop(
        client(&window_probe, &runtime, &socket, &config)
            .args(["spawn", "1", "--app-id", APP_ID])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()?,
    );
    let mut child = client(&probe_path, &runtime, &socket, &config)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let stdin = child.stdin.take().context("no probe stdin")?;
    let stdout = child.stdout.take().context("no probe stdout")?;
    let (sender, lines) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    let mut probe = Probe {
        _child: KilledOnDrop(child),
        stdin,
        lines,
        heard: Vec::new(),
    };
    probe.wait_for(|line| line == "bound", "bound")?;
    probe.wait_for(
        |line| line == format!("window {APP_ID}"),
        "the window of the test",
    )?;
    std::fs::write(&ready, "")?;

    probe.wait_for(
        |line| line.starts_with("interaction KeybindAction User "),
        "a keybind action of the user",
    )?;
    probe.wait_for(
        |line| line == "interaction WorkspaceSwitched User keybind",
        "a workspace switch by a keybind of the user",
    )?;
    probe.wait_for(
        |line| line == "interaction FocusChanged User keybind",
        "a focus change by a keybind of the user",
    )?;

    probe.send("copy")?;
    probe.wait_for(
        |line| line == "selection Clipboard text/plain;charset=utf-8,text/plain",
        "the clipboard selection with its mime types",
    )?;
    probe.wait_for(
        |line| line.starts_with("interaction ClipboardSet ") && line.ends_with(" text"),
        "clipboard_set with the text mime class",
    )?;

    probe.send("type")?;
    probe.wait_for(
        |line| typed_count(line, "injected text=").is_some_and(|count| count > 0),
        "injected key counts",
    )?;
    let typed_as_user: Vec<&String> = probe
        .heard
        .iter()
        .filter(|line| typed_count(line, "input text=").is_some_and(|count| count > 0))
        .collect();
    ensure!(
        typed_as_user.is_empty(),
        "injected keys reached input_activity: {typed_as_user:?}"
    );

    drop(probe);
    Ok(())
}
