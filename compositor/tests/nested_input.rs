//! Starts the compositor nested and checks what input its clients hear. The
//! input comes from the injector of the probe.
//!
//! Needs a host Wayland display and the probe built first:
//! `cargo build --example input_probe && cargo test --test nested_input -- --ignored`.

use std::{
    io::{BufRead as _, BufReader, Write as _},
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{Receiver, channel},
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Context, bail, ensure};

const STARTUP: Duration = Duration::from_secs(60);
const ANSWER: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(200);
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

/// A nested compositor on a runtime directory of its own.
struct Session {
    _compositor: KilledOnDrop,
    probe: PathBuf,
    runtime: PathBuf,
    socket: String,
    _scratch: tempfile::TempDir,
}

impl Session {
    fn start() -> anyhow::Result<Self> {
        let compositor = PathBuf::from(env!("CARGO_BIN_EXE_compositor"));
        let probe = compositor
            .parent()
            .context("the compositor binary has no directory")?
            .join("examples/input_probe");
        ensure!(
            probe.exists(),
            "build the probe first: cargo build --example input_probe"
        );
        let host_runtime = std::env::var_os("XDG_RUNTIME_DIR").context("no XDG_RUNTIME_DIR")?;
        let host_display = std::env::var_os("WAYLAND_DISPLAY").context("no host display")?;

        let scratch = tempfile::tempdir()?;
        let runtime = scratch.path().join("rt");
        let config = scratch.path().join("config");
        std::fs::create_dir_all(&runtime)?;
        std::fs::create_dir_all(&config)?;
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700))?;

        let compositor = KilledOnDrop(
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
                .stdout(Stdio::null())
                .stderr(std::fs::File::create(
                    scratch.path().join("compositor.log"),
                )?)
                .spawn()?,
        );
        Ok(Self {
            _compositor: compositor,
            probe,
            socket: nested_socket(&runtime)?,
            runtime,
            _scratch: scratch,
        })
    }

    fn client(&self) -> anyhow::Result<Client> {
        let mut child = Command::new(&self.probe)
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env("WAYLAND_DISPLAY", &self.socket)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let commands = child.stdin.take().context("no probe stdin")?;
        let stdout = child.stdout.take().context("no probe stdout")?;
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let client = Client {
            _probe: KilledOnDrop(child),
            commands,
            lines,
        };
        client.heard_until("ready")?;
        Ok(client)
    }
}

/// One probe: a client that can also inject input.
struct Client {
    _probe: KilledOnDrop,
    commands: ChildStdin,
    lines: Receiver<String>,
}

impl Client {
    fn heard_until(&self, last: &str) -> anyhow::Result<Vec<String>> {
        let mut heard = Vec::new();
        loop {
            match self.lines.recv_timeout(ANSWER) {
                Ok(line) if line == last => return Ok(heard),
                Ok(line) => heard.push(line),
                Err(error) => bail!("the probe never printed {last}: {error}, {heard:?}"),
            }
        }
    }

    /// Sends the commands and returns what the client heard meanwhile.
    fn after(&mut self, commands: &[&str]) -> anyhow::Result<Vec<String>> {
        for command in commands {
            writeln!(self.commands, "{command}")?;
        }
        writeln!(self.commands, "settle")?;
        self.heard_until("settled")
    }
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

fn has(heard: &[String], line: &str) -> bool {
    heard.iter().any(|heard| heard == line)
}

#[test]
#[ignore = "needs a host Wayland display and the input_probe example"]
fn a_pointer_lock_outlives_the_constraint_of_another_window() -> anyhow::Result<()> {
    let session = Session::start()?;
    let mut client = session.client()?;
    let locked = client.after(&[
        "window 400 300",
        "window 400 300",
        "move 50 50",
        "push 1 1",
        "lock-pointer 0",
        "lock-pointer 1",
    ])?;
    ensure!(has(&locked, "pointer locked 1"), "{locked:?}");
    ensure!(!has(&locked, "pointer locked 0"), "{locked:?}");

    let pushed = client.after(&["free-pointer 0", "push 20 0", "push 2000 0"])?;
    ensure!(
        !pushed.iter().any(|line| line.starts_with("pointer")),
        "the lock was let go: {pushed:?}"
    );
    Ok(())
}

#[test]
#[ignore = "needs a host Wayland display and the input_probe example"]
fn modifiers_changed_in_a_capture_reach_the_focused_window() -> anyhow::Result<()> {
    let session = Session::start()?;
    let mut client = session.client()?;
    let captured = client.after(&[
        "window 400 300",
        "capture",
        "move 99 50",
        "push 300 0",
        "key 29 1",
    ])?;
    ensure!(has(&captured, "capture entered"), "{captured:?}");
    ensure!(
        !has(&captured, "modifiers held=4 locked=0"),
        "the window heard captured keys: {captured:?}"
    );

    let released = client.after(&["end-capture"])?;
    ensure!(
        has(&released, "modifiers held=4 locked=0"),
        "the window does not know that Ctrl is down: {released:?}"
    );
    Ok(())
}

#[test]
#[ignore = "needs a host Wayland display and the input_probe example"]
fn input_held_at_the_session_lock_does_not_stay_down() -> anyhow::Result<()> {
    let session = Session::start()?;
    let mut client = session.client()?;
    let held = client.after(&[
        "window 400 300",
        "move 50 50",
        "button 272 1",
        "key 125 1",
        "key 56 1",
    ])?;
    ensure!(has(&held, "pointer button 272 pressed"), "{held:?}");
    ensure!(has(&held, "key 56 pressed"), "{held:?}");

    let locked = client.after(&["lock-session"])?;
    ensure!(has(&locked, "session locked"), "{locked:?}");
    ensure!(
        has(&locked, "keyboard enter 1 []"),
        "the lock surface got held keys: {locked:?}"
    );

    let unlocked = client.after(&["key 56 0", "key 125 0", "button 272 0", "unlock-session"])?;
    ensure!(
        has(&unlocked, "keyboard enter 0 []"),
        "keys are held after the unlock: {unlocked:?}"
    );
    let left = client.after(&["move 1 1"])?;
    ensure!(
        !left.iter().any(|line| line.starts_with("pointer motion")),
        "the button still grabs the pointer: {left:?}"
    );
    Ok(())
}

#[test]
#[ignore = "needs a host Wayland display and the input_probe example"]
fn a_menu_closes_on_a_press_outside_of_its_client() -> anyhow::Result<()> {
    let session = Session::start()?;
    let mut behind = session.client()?;
    behind.after(&["window 900 700"])?;
    let mut client = session.client()?;
    let opened = client.after(&[
        "window 400 300",
        "move 50 50",
        "button 272 1",
        "button 272 0",
        "menu 0",
        "menu 1",
    ])?;
    ensure!(
        has(&opened, "pointer button 272 released") && !has(&opened, "menu done 1"),
        "{opened:?}"
    );

    let menu = client.after(&[
        "move 50 50",
        "push -140 -90",
        "button 272 1",
        "button 272 0",
    ])?;
    ensure!(has(&menu, "pointer enter 1"), "{menu:?}");
    let submenu = client.after(&[
        "move 50 50",
        "push -100 -50",
        "button 272 1",
        "button 272 0",
    ])?;
    ensure!(has(&submenu, "pointer enter 2"), "{submenu:?}");
    let window = client.after(&["move 50 50", "push 96 108", "button 272 1", "button 272 0"])?;
    ensure!(has(&window, "pointer enter 0"), "{window:?}");
    for heard in [&menu, &submenu, &window] {
        ensure!(
            has(heard, "pointer button 272 pressed")
                && !heard.iter().any(|line| line.starts_with("menu done")),
            "a press on its own client closed a menu: {heard:?}"
        );
    }

    behind.after(&[])?;
    let outside = client.after(&["move 50 50", "push -260 0", "button 272 1", "button 272 0"])?;
    let closed: Vec<&String> = outside
        .iter()
        .filter(|line| line.starts_with("menu done"))
        .collect();
    ensure!(
        closed == ["menu done 2", "menu done 1"],
        "the topmost menu closes first: {outside:?}"
    );
    let below = behind.after(&[])?;
    ensure!(
        !below.iter().any(|line| line.starts_with("pointer button")),
        "the press that closed the menu went through it: {below:?}"
    );

    client.after(&["button 272 1", "button 272 0"])?;
    let below = behind.after(&[])?;
    ensure!(
        has(&below, "pointer button 272 pressed") && has(&below, "pointer button 272 released"),
        "the next click is lost: {below:?}"
    );
    Ok(())
}

#[test]
#[ignore = "needs a host Wayland display and the input_probe example"]
fn a_maximized_window_is_restored_by_a_drag_and_not_by_a_press() -> anyhow::Result<()> {
    let session = Session::start()?;
    let mut client = session.client()?;
    let maximized = client.after(&["window 400 300", "key 125 1", "key 50 1", "key 50 0"])?;
    ensure!(
        maximized
            .iter()
            .any(|line| line.ends_with("maximized=true")),
        "Super+M did not maximize the window: {maximized:?}"
    );

    let resized = client.after(&[
        "key 125 0",
        "move 50 50",
        "button 272 1",
        "resize 0",
        "move 50 50",
        "button 272 0",
    ])?;
    ensure!(
        !resized.iter().any(|line| line.ends_with("maximized=false")),
        "a stationary resize restored the window: {resized:?}"
    );
    let press = ["button 272 1", "drag 0", "move 50 50"];
    let pressed = client.after(&press)?;
    ensure!(
        !pressed.iter().any(|line| line.ends_with("maximized=false")),
        "a press restored the window: {pressed:?}"
    );
    let dragged = client.after(&["push 30 0", "button 272 0"])?;
    ensure!(
        has(&dragged, "configure 0 400x300 maximized=false"),
        "the drag did not restore the window: {dragged:?}"
    );
    Ok(())
}
