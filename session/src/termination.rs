//! An orderly end when the system stops the session.
//!
//! The default action of these signals kills the process where it stands: the
//! X11 lock file and socket stay behind for the next server to trip over.
//! Handlers and not a signalfd, because a signalfd needs the signals blocked
//! and every program we start would inherit that mask.

use std::time::Duration;

use smithay::reexports::rustix::process::{Signal, getpid, kill_process};
use tokio::signal::unix::{SignalKind, signal};

use crate::runtime::TaskSender;

/// How long the event loop has to unwind before the process is killed, so a
/// hung compositor still goes away when it is told to.
const UNWIND_DEADLINE: Duration = Duration::from_secs(3);

pub fn watch<State: 'static>(
    tasks: &TaskSender<State>,
    end_session: impl FnOnce(&mut State) + Send + 'static,
) {
    let sender = tasks.clone();
    tasks.spawn(async move {
        if let Err(err) = received().await {
            tracing::warn!(%err, "a termination signal ends the session without cleanup");
            return;
        }
        sender.deliver(end_session);
        tokio::time::sleep(UNWIND_DEADLINE).await;
        tracing::error!("the event loop did not stop");
        let _ = kill_process(getpid(), Signal::KILL);
    });
}

async fn received() -> std::io::Result<()> {
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    tokio::select! {
        _ = terminate.recv() => {}
        _ = interrupt.recv() => {}
    }
    Ok(())
}
