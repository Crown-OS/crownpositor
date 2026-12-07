//! Who a client is, decided once as it connects: by the executable of the
//! process that connected, and for a sandboxed client by who created its
//! security context. Global filters run while the display is busy and
//! cannot ask it anything, so the answer has to be on the client's data by
//! then.

use std::{
    path::{Path, PathBuf},
    sync::LazyLock,
};

use protocols::crownos_android_shell::AndroidPeer;
use smithay::reexports::wayland_server::Client;

use crate::{
    state::ClientState,
    utils::{development_override::development_path, same_file::is_same_file},
};

/// The sandbox engine Waydroid's security context is created with.
const WAYDROID_SANDBOX_ENGINE: &str = "id.waydro.waydroid";

static DEVELOPMENT_ANDROID_DAEMON: LazyLock<Option<PathBuf>> =
    LazyLock::new(|| development_path(KnownExecutable::AndroidDaemon.development_variable()));
static DEVELOPMENT_NOTIFICATIONS: LazyLock<Option<PathBuf>> =
    LazyLock::new(|| development_path(KnownExecutable::Notifications.development_variable()));

/// The CrownOS programs the compositor treats differently. Each one is
/// known by the device and inode of its installed executable, or of the
/// development build the compositor was started with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownExecutable {
    /// `crown-androidd`, the Android runtime daemon.
    AndroidDaemon,
    /// `crownotify`, the notification centre.
    Notifications,
}

impl KnownExecutable {
    const ALL: [Self; 2] = [Self::AndroidDaemon, Self::Notifications];

    fn installed_path(self) -> &'static Path {
        Path::new(match self {
            Self::AndroidDaemon => "/usr/bin/crown-androidd",
            Self::Notifications => "/usr/bin/crownotify",
        })
    }

    /// The variable of the compositor's environment that names a
    /// development build of the program, for nested tests.
    fn development_variable(self) -> &'static str {
        match self {
            Self::AndroidDaemon => "CROWN_ANDROID_DAEMON",
            Self::Notifications => "CROWN_NOTIFICATIONS",
        }
    }

    fn development_path(self) -> Option<&'static Path> {
        match self {
            Self::AndroidDaemon => DEVELOPMENT_ANDROID_DAEMON.as_deref(),
            Self::Notifications => DEVELOPMENT_NOTIFICATIONS.as_deref(),
        }
    }

    /// The program at `executable`, the verified executable of a process
    /// that connected. A copy of a program elsewhere is not the program.
    pub fn of_executable(executable: &Path) -> Option<Self> {
        Self::ALL.into_iter().find(|known| {
            [Some(known.installed_path()), known.development_path()]
                .into_iter()
                .flatten()
                .any(|path| is_same_file(executable, path))
        })
    }
}

/// An unsandboxed client is the Android daemon when its executable is the
/// daemon.
pub fn unsandboxed_android_peer(executable: Option<KnownExecutable>) -> Option<AndroidPeer> {
    (executable == Some(KnownExecutable::AndroidDaemon)).then_some(AndroidPeer::Daemon)
}

/// A client from a security context is the hwcomposer when the context is
/// Waydroid's and `creator` — the unsandboxed client that created it, as it
/// was when it created it — is the daemon.
pub fn sandboxed_android_peer(
    sandbox_engine: Option<&str>,
    creator: Option<AndroidPeer>,
) -> Option<AndroidPeer> {
    (sandbox_engine == Some(WAYDROID_SANDBOX_ENGINE) && creator == Some(AndroidPeer::Daemon))
        .then_some(AndroidPeer::Hwcomposer)
}

/// Which part of the CrownOS Android runtime `client` is, if any. Only those
/// see `crownos_android_shell_v1`.
pub fn android_peer(client: &Client) -> Option<AndroidPeer> {
    client
        .get_data::<ClientState>()
        .and_then(|state| state.android_peer)
}

/// Which of our programs `client` is, if it is one and unsandboxed.
pub fn executable(client: &Client) -> Option<KnownExecutable> {
    client
        .get_data::<ClientState>()
        .and_then(|state| state.known_executable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_executables_are_unknown() -> std::io::Result<()> {
        let directory = tempfile::tempdir()?;
        let same_name = directory.path().join("crown-androidd");
        std::fs::write(&same_name, b"not the daemon")?;
        for path in [
            same_name.as_path(),
            Path::new("/usr/bin/waydroid"),
            Path::new("/"),
        ] {
            assert_eq!(KnownExecutable::of_executable(path), None, "{path:?}");
        }
        assert_eq!(
            KnownExecutable::of_executable(&std::env::current_exe()?),
            None
        );
        Ok(())
    }

    #[test]
    fn only_the_daemon_is_an_unsandboxed_android_peer() {
        assert_eq!(
            unsandboxed_android_peer(Some(KnownExecutable::AndroidDaemon)),
            Some(AndroidPeer::Daemon)
        );
        assert_eq!(
            unsandboxed_android_peer(Some(KnownExecutable::Notifications)),
            None
        );
        assert_eq!(unsandboxed_android_peer(None), None);
    }

    #[test]
    fn only_waydroids_context_from_the_daemon_is_the_hwcomposer() {
        let daemon = Some(AndroidPeer::Daemon);
        assert_eq!(
            sandboxed_android_peer(Some(WAYDROID_SANDBOX_ENGINE), daemon),
            Some(AndroidPeer::Hwcomposer)
        );
        assert_eq!(
            sandboxed_android_peer(Some(WAYDROID_SANDBOX_ENGINE), None),
            None
        );
        assert_eq!(
            sandboxed_android_peer(Some(WAYDROID_SANDBOX_ENGINE), Some(AndroidPeer::Hwcomposer)),
            None,
            "a sandboxed creator vouches for nothing"
        );
        assert_eq!(sandboxed_android_peer(Some("org.flatpak"), daemon), None);
        assert_eq!(sandboxed_android_peer(None, daemon), None);
    }
}
