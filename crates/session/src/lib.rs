pub mod child;
pub mod controls;
pub mod process_env;
pub mod runtime;
pub mod socket;
pub mod termination;
pub mod xdg;
use std::process::ExitCode;
/// The exit status that tells the tty launcher to start the compositor again.
pub const RESTART_SESSION_STATUS: u8 = 75;

/// How the session ended, and so what the launcher does next.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Exit {
    #[default]
    Quit,
    RestartSession,
}

impl Exit {
    pub fn status(self) -> ExitCode {
        match self {
            Self::Quit => ExitCode::SUCCESS,
            Self::RestartSession => ExitCode::from(RESTART_SESSION_STATUS),
        }
    }
}
