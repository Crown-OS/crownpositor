//! Starts the compositor nested and walks one agent workspace through its life: the agent makes
//! it, a window launched with `WORKSPACE=agent-1` maps there, the agent's cursor clicks that
//! window on the hidden output, the user watches it, takes it over, resumes the agent and stops
//! it. Needs a host Wayland display and the probe built first:
//! `cargo build --example agent_workspace_probe &&
//! cargo test --test nested_agent_workspace -- --ignored`.

use std::{
    io::{BufRead as _, BufReader, Write as _},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{Receiver, channel},
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Context, bail};

const STARTUP: Duration = Duration::from_secs(60);
const ANSWER: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(100);
const NO_X11_BRIDGE: &str = "/nonexistent/xwayland-satellite";
const NO_SESSION_BUS: &str = "unix:path=/nonexistent/bus";

struct KilledOnDrop(Child);

impl Drop for KilledOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The lines a child printed, and those it printed since the last check.
struct Lines {
    receiver: Receiver<String>,
    heard: Vec<String>,
}

impl Lines {
    fn of(child: &mut Child) -> anyhow::Result<Self> {
        let stdout = child.stdout.take().context("no stdout")?;
        let (send, receiver) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = send.send(line);
            }
        });
        Ok(Self {
            receiver,
            heard: Vec::new(),
        })
    }

    /// Waits for a line that starts with `wanted`, and forgets every line up to it.
    fn wait_for(&mut self, wanted: &str) -> anyhow::Result<String> {
        self.wait_longer_for(wanted, ANSWER)
    }

    /// Fails if a line that starts with `unwanted` comes within `patience`.
    fn never_hears(&mut self, unwanted: &str, patience: Duration) -> anyhow::Result<()> {
        let started = Instant::now();
        while started.elapsed() < patience {
            self.heard.extend(self.receiver.try_iter());
            if let Some(line) = self.heard.iter().find(|line| line.starts_with(unwanted)) {
                bail!("heard {line:?}");
            }
            sleep(POLL);
        }
        Ok(())
    }

    fn wait_longer_for(&mut self, wanted: &str, patience: Duration) -> anyhow::Result<String> {
        let (line, _) = self.wait_with_earlier(wanted, patience)?;
        Ok(line)
    }

    /// Waits for a line that starts with `wanted`, and fails when a line before it starts
    /// with `unwanted`.
    fn wait_for_without(&mut self, wanted: &str, unwanted: &str) -> anyhow::Result<String> {
        let (line, earlier) = self.wait_with_earlier(wanted, ANSWER)?;
        if let Some(heard) = earlier.iter().find(|line| line.starts_with(unwanted)) {
            bail!("heard {heard:?} before {wanted}");
        }
        Ok(line)
    }

    /// The first line that starts with `wanted`, and the lines before it.
    fn wait_with_earlier(
        &mut self,
        wanted: &str,
        patience: Duration,
    ) -> anyhow::Result<(String, Vec<String>)> {
        let started = Instant::now();
        while started.elapsed() < patience {
            self.heard.extend(self.receiver.try_iter());
            if let Some(index) = self.heard.iter().position(|line| line.starts_with(wanted)) {
                let mut earlier: Vec<String> = self.heard.drain(..=index).collect();
                let line = earlier.pop().unwrap_or_default();
                return Ok((line, earlier));
            }
            sleep(POLL);
        }
        bail!("never heard {wanted}: {:?}", self.heard)
    }
}

fn send(stdin: &mut ChildStdin, command: &str) -> anyhow::Result<()> {
    writeln!(stdin, "{command}")?;
    stdin.flush()?;
    Ok(())
}

fn grants(probe: &Path) -> String {
    format!(
        "(ask_on_first_use: false, host_default: Deny, migrated_agents: true, grants: {{{:?}: (scopes: [WaylandAgentCursor], expires: Never)}})\n",
        format!("exe:{}", probe.display())
    )
}

fn probe(
    path: &Path,
    mode: &str,
    runtime: &Path,
    socket: &str,
    workspace: Option<&str>,
) -> anyhow::Result<Child> {
    let mut command = Command::new(path);
    command
        .arg(mode)
        .env("XDG_RUNTIME_DIR", runtime)
        .env("WAYLAND_DISPLAY", socket)
        .env_remove("WORKSPACE")
        .env_remove("LD_LIBRARY_PATH")
        .env_remove("LD_PRELOAD")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if let Some(workspace) = workspace {
        command.env("WORKSPACE", workspace);
    }
    Ok(command.spawn()?)
}

/// A nested compositor, killed when dropped, and what a probe needs to reach it.
struct Nested {
    _compositor: KilledOnDrop,
    _scratch: tempfile::TempDir,
    runtime: PathBuf,
    socket: String,
    probe: PathBuf,
}

/// Starts the compositor nested in the host display, with the probe granted agent cursors.
fn start_nested(name: &str) -> anyhow::Result<Nested> {
    let built = PathBuf::from(env!("CARGO_BIN_EXE_compositor"))
        .parent()
        .context("the compositor binary has no directory")?
        .join("examples/agent_workspace_probe");
    let host_runtime = std::env::var_os("XDG_RUNTIME_DIR").context("no XDG_RUNTIME_DIR")?;
    let host_display = std::env::var_os("WAYLAND_DISPLAY").context("no host display")?;
    let scratch_directory = tempfile::Builder::new()
        .prefix(&format!("agent-workspace-{name}-"))
        .tempdir()?;
    let scratch = scratch_directory.path();
    let runtime = scratch.join("rt");
    let config = scratch.join("config");
    std::fs::create_dir_all(&runtime)?;
    std::fs::create_dir_all(&config)?;
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700))?;
    let path = scratch.join("agent-workspace-probe");
    std::fs::copy(&built, &path)?;
    std::fs::write(config.join("context_access.ron"), grants(&path))?;

    let compositor = KilledOnDrop(
        Command::new(env!("CARGO_BIN_EXE_compositor"))
            .env("CROWN_BACKEND", "winit")
            .env("CROWN_CONFIG_DIR", &config)
            .env("XDG_RUNTIME_DIR", &runtime)
            .env(
                "WAYLAND_DISPLAY",
                Path::new(&host_runtime).join(host_display),
            )
            .env_remove("WORKSPACE")
            .env("CROWN_XWAYLAND_SATELLITE", NO_X11_BRIDGE)
            .env("DBUS_SESSION_BUS_ADDRESS", NO_SESSION_BUS)
            .env("RUST_LOG", "info")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(scratch.join("compositor.log"))?)
            .spawn()?,
    );
    let started = Instant::now();
    let socket = loop {
        let found = std::fs::read_dir(&runtime)?
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .find(|name| name.starts_with("wayland-") && !name.ends_with(".lock"));
        if let Some(socket) = found {
            break socket;
        }
        if started.elapsed() > STARTUP {
            bail!("the nested compositor did not start");
        }
        sleep(POLL);
    };
    Ok(Nested {
        _compositor: compositor,
        _scratch: scratch_directory,
        runtime,
        socket,
        probe: path,
    })
}

#[test]
#[ignore = "needs a host Wayland display and the agent_workspace_probe example"]
fn an_agent_workspace_is_watched_taken_over_resumed_and_stopped() -> anyhow::Result<()> {
    let nested = start_nested("lifecycle")?;
    let (path, runtime, socket) = (&nested.probe, &nested.runtime, &nested.socket);

    let mut agent = probe(path, "agent", runtime, socket, None)?;
    let mut commands = agent.stdin.take().context("no agent stdin")?;
    let mut said = Lines::of(&mut agent)?;
    let _agent = KilledOnDrop(agent);

    send(&mut commands, "create Edit website text")?;
    said.wait_longer_for("ready agent-1", STARTUP)?;
    said.wait_for("control agent-1 working")?;

    let mut window = probe(path, "window", runtime, socket, Some("agent-1"))?;
    let mut shown = Lines::of(&mut window)?;
    let _window = KilledOnDrop(window);
    shown.wait_longer_for("enter AGENT-1", STARTUP)?;

    send(&mut commands, "cursor agent-1")?;
    said.wait_for("created agent-")?;
    shown.wait_for("seat agent-")?;
    send(&mut commands, "click")?;
    shown.wait_for("pointer agent-")?;
    shown.wait_for("button agent-")?;

    send(&mut commands, "watch agent-1")?;
    said.wait_for("watched agent-1 1")?;

    send(&mut commands, "create Write the changelog")?;
    said.wait_for("ready agent-2")?;
    said.wait_for("control agent-2 working")?;
    send(&mut commands, "watch agent-2")?;
    said.wait_for("watched agent-1 0")?;
    said.wait_for("watched agent-2 1")?;
    send(&mut commands, "watch agent-1")?;
    said.wait_for("watched agent-2 0")?;
    said.wait_for("watched agent-1 1")?;

    send(&mut commands, "takeover agent-1")?;
    said.wait_for("revoked paused")?;
    said.wait_for("paused")?;
    said.wait_for("control agent-1 paused")?;
    let entered = shown.wait_for("enter ")?;
    if entered.ends_with("AGENT-1") {
        bail!("the window stayed on the agent output after the takeover");
    }

    send(&mut commands, "watch agent-2")?;
    said.wait_for("watched agent-2 1")?;
    send(&mut commands, "resume agent-1")?;
    said.wait_for("resumed")?;
    said.wait_for_without("control agent-1 working", "watched ")?;
    shown.wait_for("enter AGENT-1")?;

    send(&mut commands, "stop agent-1")?;
    said.wait_for("stopped")?;
    said.wait_for("removed agent-1")?;

    Ok(())
}

/// One probe window, killed when dropped, and the lines it prints.
fn window(nested: &Nested, workspace: Option<&str>) -> anyhow::Result<(KilledOnDrop, Lines)> {
    let mut child = probe(
        &nested.probe,
        "window",
        &nested.runtime,
        &nested.socket,
        workspace,
    )?;
    let lines = Lines::of(&mut child)?;
    Ok((KilledOnDrop(child), lines))
}

/// The next `watched` line the agent printed, which has to be `expected`.
fn expect_watched(said: &mut Lines, expected: &str) -> anyhow::Result<()> {
    let line = said.wait_for("watched ")?;
    if line != expected {
        bail!("expected {expected:?}, heard {line:?}");
    }
    Ok(())
}

/// Watching one agent after another tells each which it is, ends first and without repeats;
/// resume takes back the agent's windows and leaves the user's own; a window for a stopped
/// agent workspace maps nowhere.
#[test]
#[ignore = "needs a host Wayland display and the agent_workspace_probe example"]
fn watch_resume_and_stop_touch_only_the_agents_own() -> anyhow::Result<()> {
    let nested = start_nested("ownership")?;
    let mut agent = probe(
        &nested.probe,
        "agent",
        &nested.runtime,
        &nested.socket,
        None,
    )?;
    let mut commands = agent.stdin.take().context("no agent stdin")?;
    let mut said = Lines::of(&mut agent)?;
    let _agent = KilledOnDrop(agent);

    send(&mut commands, "create First task")?;
    said.wait_longer_for("ready agent-1", STARTUP)?;
    send(&mut commands, "create Second task")?;
    said.wait_for("ready agent-2")?;
    let (_own, mut own) = window(&nested, Some("agent-1"))?;
    own.wait_longer_for("enter AGENT-1", STARTUP)?;

    send(&mut commands, "watch agent-1")?;
    expect_watched(&mut said, "watched agent-1 1")?;
    send(&mut commands, "watch agent-2")?;
    expect_watched(&mut said, "watched agent-1 0")?;
    expect_watched(&mut said, "watched agent-2 1")?;
    // Watching what is already watched changes nothing, so the next lines are the switch back.
    send(&mut commands, "watch agent-2")?;
    send(&mut commands, "watch agent-1")?;
    expect_watched(&mut said, "watched agent-2 0")?;
    expect_watched(&mut said, "watched agent-1 1")?;

    send(&mut commands, "takeover agent-1")?;
    expect_watched(&mut said, "watched agent-1 0")?;
    said.wait_for("paused")?;
    own.wait_for("enter ")?;

    // The paused workspace is on screen now, so a window of the user's own maps there, and
    // one launched for the paused agent workspace does too.
    let (_personal, mut personal) = window(&nested, None)?;
    personal.wait_longer_for("enter ", STARTUP)?;
    let (_late, mut late) = window(&nested, Some("agent-1"))?;
    late.wait_longer_for("enter ", STARTUP)?;

    send(&mut commands, "resume agent-1")?;
    said.wait_for("resumed")?;
    own.wait_for("enter AGENT-1")?;
    late.wait_for("enter AGENT-1")?;
    personal.never_hears("enter AGENT-1", Duration::from_secs(2))?;

    send(&mut commands, "stop agent-1")?;
    said.wait_for("stopped")?;
    said.wait_for("removed agent-1")?;
    let (_stray, mut stray) = window(&nested, Some("agent-1"))?;
    stray.wait_longer_for("mapped", STARTUP)?;
    stray.never_hears("enter ", Duration::from_secs(3))?;

    Ok(())
}

#[test]
#[ignore = "needs a host Wayland display and the agent_workspace_probe example"]
fn takeover_at_capacity_and_revocation_without_a_cursor() -> anyhow::Result<()> {
    let nested = start_nested("revoke")?;
    let (path, runtime, socket) = (&nested.probe, &nested.runtime, &nested.socket);
    let mut agent = probe(path, "agent", runtime, socket, None)?;
    let mut commands = agent.stdin.take().context("no agent stdin")?;
    let mut said = Lines::of(&mut agent)?;
    let _agent = KilledOnDrop(agent);

    send(&mut commands, "create First")?;
    said.wait_longer_for("ready agent-1", STARTUP)?;
    send(&mut commands, "cursor agent-1")?;
    said.wait_for("created agent-")?;
    send(&mut commands, "create No cursor")?;
    said.wait_for("ready agent-2")?;

    let mut window = probe(path, "window", runtime, socket, Some("agent-2"))?;
    let mut shown = Lines::of(&mut window)?;
    let _window = KilledOnDrop(window);
    shown.wait_longer_for("enter AGENT-2", STARTUP)?;
    send(&mut commands, "fill-workspaces")?;
    said.wait_for("filled")?;
    send(&mut commands, "takeover agent-2")?;
    said.wait_for("paused")?;
    said.wait_for("control agent-2 paused")?;
    let user_output = shown.wait_for("enter ")?;
    if user_output.ends_with("AGENT-2") || user_output.trim() == "enter" {
        bail!("takeover at capacity did not reach a named user output");
    }
    send(&mut commands, "resume agent-2")?;
    said.wait_for("resumed")?;
    shown.wait_for("enter AGENT-2")?;
    send(&mut commands, "revoke-agents")?;
    said.wait_for("revoked allagents")?;
    said.wait_for("stopped")?;
    said.wait_for("stopped")?;
    said.wait_for("control agent-2 finished")?;
    shown.never_hears(&user_output, Duration::from_millis(300))?;
    send(&mut commands, "takeover agent-2")?;
    said.wait_for_without("removed agent-2", "control agent-2 paused")?;
    shown.wait_for(&user_output)?;
    Ok(())
}
