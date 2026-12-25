//! The bridge between the compositor thread and async work.
//!
//! The rendering thread runs calloop and must never block — a frame missed
//! because something `await`ed inline is a visible stutter. So async work
//! (IPC, config watching, portals, anything network- or disk-shaped) runs on
//! a small Tokio pool, and its *results* come back as closures over `&mut
//! State`, delivered through a calloop channel that wakes the loop like any
//! other event source.
//!
//! ```text
//!  compositor thread                     tokio workers
//!  ──────────────────                    ─────────────
//!  tasks.run(future, on_done) ───────▶ future.await
//!        ▲                                   │
//!        │  calloop channel (wakes loop)     │
//!  on_done(&mut State, value) ◀────── send(Box<closure>)
//! ```
//!
//! Nothing here is graphics-specific; the render loop only interacts with it
//! by *not being blocked*.

use std::{future::Future, sync::Arc};

use anyhow::Context as _;
use calloop::{LoopHandle, channel};

/// A completion that runs on the compositor thread with full state access.
type StateTask<State> = Box<dyn FnOnce(&mut State) + Send>;

/// Handle for spawning async work. Cheap to clone; hand it to anything that
/// needs to do slow work off the compositor thread.
pub struct TaskSender<State> {
    runtime: Arc<tokio::runtime::Runtime>,
    completions: channel::Sender<StateTask<State>>,
}

impl<State> Clone for TaskSender<State> {
    fn clone(&self) -> Self {
        Self {
            runtime: self.runtime.clone(),
            completions: self.completions.clone(),
        }
    }
}
impl<State: 'static> TaskSender<State> {
    /// Builds the Tokio pool and plugs its completion channel into the event
    /// loop. Called once, from state construction.
    pub fn init(handle: &LoopHandle<'static, State>) -> anyhow::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            // Two is plenty: these workers host waiting, not computation.
            .worker_threads(2)
            .thread_name("crown-async")
            .enable_all()
            .build()
            .with_context(|| "failed to build the tokio runtime")?;

        let (sender, receiver) = channel::channel::<StateTask<State>>();
        handle
            .insert_source(receiver, |event, _, state| {
                if let channel::Event::Msg(task) = event {
                    task(state);
                }
            })
            .map_err(|err| {
                anyhow::anyhow!("failed to insert the async completion source: {err}")
            })?;

        Ok(Self {
            runtime: Arc::new(runtime),
            completions: sender,
        })
    }

    /// Runs `future` on the async pool; when it resolves, `on_done` runs on
    /// the compositor thread with the result and `&mut State`.
    ///
    /// The completion is delivered through the event loop, so it obeys the
    /// same ordering as every other event — it can queue redraws, touch the
    /// shell, anything.
    pub fn run<F, T, C>(&self, future: F, on_done: C)
    where
        F: Future<Output = T> + Send + 'static,
        T: Send + 'static,
        C: FnOnce(&mut State, T) + Send + 'static,
    {
        let completions = self.completions.clone();
        self.runtime.spawn(async move {
            let value = future.await;
            // A send failure means the compositor is shutting down; the
            // result has nowhere meaningful to go.
            if completions
                .send(Box::new(move |state| on_done(state, value)))
                .is_err()
            {
                tracing::debug!("async completion dropped: event loop is gone");
            }
        });
    }

    /// Runs `task` on the compositor thread, from any thread: how a worker
    /// that produces a stream of results hands each one over.
    pub fn deliver(&self, task: impl FnOnce(&mut State) + Send + 'static) {
        if self.completions.send(Box::new(task)).is_err() {
            tracing::debug!("delivery dropped: event loop is gone");
        }
    }

    /// Starts a process on the pool's reactor, so its exit can be awaited there. The pid is
    /// known when this returns.
    pub fn spawn_process(
        &self,
        command: &mut tokio::process::Command,
    ) -> std::io::Result<tokio::process::Child> {
        let _entered = self.runtime.enter();
        command.spawn()
    }

    /// Starts a program whose exit nobody waits for, and gives its pid. The pool
    /// waits for it, because an exited child stays a zombie until its parent does.
    pub fn spawn_and_reap(&self, command: std::process::Command) -> std::io::Result<Option<u32>> {
        let program = command.get_program().to_owned();
        let mut child = self.spawn_process(&mut command.into())?;
        let pid = child.id();
        self.spawn(async move {
            match child.wait().await {
                Ok(status) => tracing::debug!(?program, %status, "exited"),
                Err(err) => tracing::warn!(?program, %err, "cannot wait for a program"),
            }
        });
        Ok(pid)
    }

    /// Fire-and-forget async work that never needs the compositor state.
    pub fn spawn<F>(&self, future: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.runtime.spawn(future);
    }
}

#[cfg(test)]
mod tests {
    use std::{
        path::PathBuf,
        process::Command,
        time::{Duration, Instant},
    };

    use anyhow::ensure;
    use smithay::reexports::rustix::process::{Pid, getsid};

    use super::*;
    use crate::child::detach;

    const REAPED_WITHIN: Duration = Duration::from_secs(10);
    const POLL: Duration = Duration::from_millis(10);

    fn tasks() -> anyhow::Result<TaskSender<()>> {
        TaskSender::init(&calloop::EventLoop::try_new()?.handle())
    }

    #[test]
    fn a_program_that_exits_leaves_no_zombie() -> anyhow::Result<()> {
        let (stdin, keeps_it_running) = std::io::pipe()?;
        let mut command = Command::new("cat");
        command.stdin(stdin);
        detach(&mut command);

        let tasks = tasks()?;
        let pid = tasks.spawn_and_reap(command)?.context("no pid")?;
        let leader = Pid::from_raw(pid.try_into()?);
        assert_eq!(getsid(leader).ok(), leader, "it has a session of its own");

        drop(keeps_it_running);
        let process = PathBuf::from(format!("/proc/{pid}"));
        let deadline = Instant::now() + REAPED_WITHIN;
        while process.exists() {
            ensure!(
                Instant::now() < deadline,
                "still a child: {}",
                std::fs::read_to_string(process.join("stat"))?
            );
            std::thread::sleep(POLL);
        }
        Ok(())
    }

    #[test]
    fn a_program_that_cannot_start_is_an_error_at_once() -> anyhow::Result<()> {
        let started = tasks()?.spawn_and_reap(Command::new("/nonexistent/program"));
        assert_eq!(
            started.err().map(|error| error.kind()),
            Some(std::io::ErrorKind::NotFound)
        );
        Ok(())
    }
}
