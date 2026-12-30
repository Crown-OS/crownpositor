//! Starts the compositor nested and checks what paces its clients: each frame
//! gets presentation feedback, a frame held for later costs no frames until
//! it is due, and clients draw again after an output goes in the middle of an
//! animation. Needs a host Wayland display and the probes built first:
//! `cargo build --example presentation_probe --example multi_monitor_probe
//! --example wlr_outputs && cargo test --test nested_presentation -- --ignored`.

use std::{
    collections::HashMap,
    fs::File,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use anyhow::{Context, bail, ensure};
use rustix::time::{ClockId, clock_gettime};

const NESTED_SOCKET: &str = "wayland-1";
const STARTUP: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(50);
/// A hidden client gets a callback about once each second.
const RECOVERY: Duration = Duration::from_secs(5);
const VISIBLE: &str = "nested-presentation-visible";
const HIDDEN: &str = "nested-presentation-hidden";
const HELD_FOR_MS: u64 = 6000;
/// Enough for the opening animation of a window.
const SETTLE: Duration = Duration::from_millis(1500);

struct KilledOnDrop(Child);

impl Drop for KilledOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Session {
    examples: PathBuf,
    runtime: PathBuf,
    _compositor: KilledOnDrop,
    _scratch: tempfile::TempDir,
}

#[derive(Default)]
struct Events {
    commits: HashMap<u64, u64>,
    presented: HashMap<u64, u64>,
    discarded: HashMap<u64, u64>,
    callbacks: HashMap<u64, u64>,
    targets: HashMap<u64, u64>,
}

impl Session {
    fn start(outputs: u8) -> anyhow::Result<Self> {
        let host_runtime = std::env::var_os("XDG_RUNTIME_DIR").context("no XDG_RUNTIME_DIR")?;
        let host_display = std::env::var_os("WAYLAND_DISPLAY").context("no host display")?;
        let compositor = PathBuf::from(env!("CARGO_BIN_EXE_compositor"));
        let examples = compositor
            .parent()
            .context("the compositor binary has no directory")?
            .join("examples");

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
                examples.join("multi_monitor_probe").display().to_string()
            ),
        )?;
        let running = Command::new(&compositor)
            .env("CROWN_BACKEND", "winit")
            .env("CROWN_NESTED_OUTPUTS", outputs.to_string())
            .env("CROWN_CONFIG_DIR", &config)
            // The system layer starts the panels, which add their own frames.
            .env("CROWN_CONFIG_LAYERS", "")
            .env("CROWN_CONFIG_HISTORY", "")
            .env("XDG_RUNTIME_DIR", &runtime)
            .env(
                "WAYLAND_DISPLAY",
                Path::new(&host_runtime).join(host_display),
            )
            .env("WAYLAND_DEBUG", "client")
            .env("RUST_LOG", "warn")
            .env_remove("CROWN_NESTED_NAMES")
            .env_remove("CROWN_NESTED_EDID")
            .env_remove("WORKSPACE")
            .stdout(Stdio::null())
            .stderr(File::create(runtime.join("host-protocol.log"))?)
            .spawn()?;
        let session = Self {
            examples,
            runtime,
            _compositor: KilledOnDrop(running),
            _scratch: scratch,
        };
        wait_until("the nested socket", STARTUP, || {
            Ok(session.runtime.join(NESTED_SOCKET).exists())
        })?;
        Ok(session)
    }

    fn probe(&self, name: &str) -> anyhow::Result<Command> {
        let path = self.examples.join(name);
        ensure!(
            path.exists(),
            "build the probe first: cargo build --example {name}"
        );
        let mut command = Command::new(path);
        command
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env("WAYLAND_DISPLAY", NESTED_SOCKET)
            .env_remove("WORKSPACE")
            .stdout(Stdio::null());
        Ok(command)
    }

    fn run(&self, name: &str, arguments: &[&str]) -> anyhow::Result<()> {
        let status = self.probe(name)?.args(arguments).status()?;
        ensure!(status.success(), "{name} {arguments:?} failed");
        Ok(())
    }

    fn client(
        &self,
        arguments: &[&str],
        app_id: &str,
        workspace: &str,
    ) -> anyhow::Result<KilledOnDrop> {
        Ok(KilledOnDrop(
            self.probe("presentation_probe")?
                .args(arguments)
                .env("WORKSPACE", workspace)
                .stdout(File::create(self.runtime.join(app_id))?)
                .spawn()?,
        ))
    }

    fn events(&self, app_id: &str) -> anyhow::Result<Events> {
        let log = std::fs::read_to_string(self.runtime.join(app_id))?;
        let mut events = Events::default();
        for line in log
            .split_inclusive('\n')
            .take_while(|line| line.ends_with('\n'))
        {
            let mut fields = line.split_whitespace();
            let records = match fields.next() {
                Some("commit") => &mut events.commits,
                Some("presented") => &mut events.presented,
                Some("discarded") => &mut events.discarded,
                Some("callback") => &mut events.callbacks,
                Some("target") => &mut events.targets,
                _ => continue,
            };
            let frame = fields.next().context("missing frame number")?.parse()?;
            let time = fields.next().context("missing event time")?.parse()?;
            records.insert(frame, time);
        }
        Ok(events)
    }

    fn wait_for_callbacks(&self, app_id: &str, count: usize) -> anyhow::Result<()> {
        let since = now();
        wait_until(&format!("callbacks of {app_id}"), RECOVERY, || {
            let callbacks = self.events(app_id)?.callbacks;
            Ok(callbacks.values().filter(|at| **at >= since).count() >= count)
        })
    }

    /// The frames that the host has received so far.
    fn host_frames(&self) -> anyhow::Result<usize> {
        let trace = std::fs::read(self.runtime.join("host-protocol.log"))?;
        Ok(String::from_utf8_lossy(&trace)
            .lines()
            .filter(|line| line.contains("-> wl_surface") && line.contains(".commit("))
            .count())
    }
}

/// Microseconds on the clock of the probe's log.
fn now() -> u64 {
    let time = clock_gettime(ClockId::Monotonic);
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32).as_micros() as u64
}

fn wait_until(
    what: &str,
    limit: Duration,
    mut ready: impl FnMut() -> anyhow::Result<bool>,
) -> anyhow::Result<()> {
    let started = Instant::now();
    while started.elapsed() < limit {
        if ready()? {
            return Ok(());
        }
        sleep(POLL);
    }
    bail!("timed out waiting for {what}")
}

#[test]
#[ignore = "needs a host Wayland display"]
fn each_frame_is_reported_as_shown_or_dropped() -> anyhow::Result<()> {
    let session = Session::start(1)?;
    let _client = session.client(&["animate", VISIBLE], VISIBLE, "1")?;
    session.wait_for_callbacks(VISIBLE, 20)?;
    let asked_until = now();
    sleep(Duration::from_millis(500));

    let events = session.events(VISIBLE)?;
    for (frame, at) in &events.commits {
        if *at < asked_until {
            ensure!(
                events.presented.contains_key(frame) || events.discarded.contains_key(frame),
                "no feedback for frame {frame}"
            );
        }
    }
    let shown = events.presented.len();
    ensure!(shown >= 10, "only {shown} frames were shown");
    for (frame, at) in events.presented {
        let sent = events
            .commits
            .get(&frame)
            .with_context(|| format!("no commit for frame {frame}"))?;
        ensure!(at >= *sent, "frame {frame} was shown before it was sent");
    }
    Ok(())
}

#[test]
#[ignore = "needs a host Wayland display"]
fn a_frame_held_for_later_draws_nothing_until_it_is_due() -> anyhow::Result<()> {
    let session = Session::start(1)?;
    let _client = session.client(&["timed", VISIBLE, &HELD_FOR_MS.to_string()], VISIBLE, "1")?;
    wait_until("the held frame", STARTUP, || {
        Ok(!session.events(VISIBLE)?.targets.is_empty())
    })?;
    let (frame, target) = session
        .events(VISIBLE)?
        .targets
        .into_iter()
        .next()
        .context("no held frame")?;

    sleep(SETTLE);
    let before = session.host_frames()?;
    ensure!(before > 0, "the host log shows no frames");
    sleep(Duration::from_secs(3));
    let drawn = session.host_frames()? - before;
    ensure!(now() < target, "the check ran past the due time");
    ensure!(drawn <= 2, "{drawn} frames were drawn for a held commit");
    ensure!(
        !session.events(VISIBLE)?.callbacks.contains_key(&frame),
        "the held frame was shown early"
    );

    wait_until("the held frame to be shown", RECOVERY, || {
        Ok(session.events(VISIBLE)?.presented.contains_key(&frame))
    })?;
    let shown = *session
        .events(VISIBLE)?
        .presented
        .get(&frame)
        .context("missing presentation time")?;
    ensure!(shown >= target, "the frame was shown before its time");
    let late = Duration::from_micros(shown - target);
    ensure!(late < Duration::from_millis(500), "shown {late:?} late");
    Ok(())
}

#[test]
#[ignore = "needs a host Wayland display"]
fn clients_draw_again_when_an_output_goes_during_a_switch() -> anyhow::Result<()> {
    let session = Session::start(2)?;
    let _visible = session.client(&["animate", VISIBLE], VISIBLE, "1")?;
    let _hidden = session.client(&["animate", HIDDEN], HIDDEN, "2")?;
    session.wait_for_callbacks(VISIBLE, 5)?;
    session.wait_for_callbacks(HIDDEN, 1)?;

    for (switching, setting) in [
        ("winit-1", &["--apply", "winit-1", "off=true"][..]),
        ("winit-2", &["--apply", "winit-1"][..]),
    ] {
        session.run("multi_monitor_probe", &["activate", switching, "2,1"])?;
        session.run("wlr_outputs", setting)?;
        // One callback can answer a frame from before the change. On the
        // output that stays, both clients are on a workspace out of sight.
        for client in [VISIBLE, HIDDEN] {
            session.wait_for_callbacks(client, 2)?;
        }
    }
    Ok(())
}
