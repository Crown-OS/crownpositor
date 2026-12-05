//! The single action vocabulary.
//!
//! Keyboard chords, touchpad gestures and later IPC all resolve to an [`Action`]
//! and go down one dispatch path, `State::handle_action`. No second enum for
//! gestures — that is how "swipe left" and "Super+Tab" drift apart.

use std::str::FromStr;

use thiserror::Error;

/// Which way a focus or move operation goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl FromStr for Direction {
    type Err = ParseActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "left" => Ok(Self::Left),
            "right" => Ok(Self::Right),
            "up" => Ok(Self::Up),
            "down" => Ok(Self::Down),
            other => Err(ParseActionError::bad_argument("direction", other)),
        }
    }
}

pub use crate::controls::{Control, MediaCommand, Step};
pub use crate::shell::workspace::WorkspaceRef;
pub use crate::state::clamshell::Lid;

impl FromStr for WorkspaceRef {
    type Err = ParseActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "prev" || s == "previous" {
            return Ok(Self::Previous);
        }
        // A leading sign means relative, a bare number absolute.
        if let Some(rest) = s.strip_prefix(['+', '-']) {
            let magnitude: i32 = rest
                .parse()
                .map_err(|_| ParseActionError::bad_argument("workspace", s))?;
            let signed = if s.starts_with('-') {
                -magnitude
            } else {
                magnitude
            };
            return Ok(Self::Relative(signed));
        }
        s.parse::<usize>()
            .map(Self::Index)
            .map_err(|_| ParseActionError::bad_argument("workspace", s))
    }
}

pub use crate::layout::{SnapZone, WorkspaceMode};

/// Parses the `set-mode` argument. The spellings are the config's own, in
/// kebab case.
pub fn parse_mode(s: &str) -> Result<WorkspaceMode, ParseActionError> {
    match s {
        "tiling" | "tiled" => Ok(WorkspaceMode::Tiling),
        "floating" => Ok(WorkspaceMode::Floating),
        other => Err(ParseActionError::bad_argument("mode", other)),
    }
}

/// Parses the `snap` argument.
pub fn parse_zone(s: &str) -> Result<SnapZone, ParseActionError> {
    match s {
        "left" => Ok(SnapZone::LeftHalf),
        "right" => Ok(SnapZone::RightHalf),
        "top-left" => Ok(SnapZone::TopLeft),
        "top-right" => Ok(SnapZone::TopRight),
        "bottom-left" => Ok(SnapZone::BottomLeft),
        "bottom-right" => Ok(SnapZone::BottomRight),
        "maximize" | "top" => Ok(SnapZone::Maximize),
        other => Err(ParseActionError::bad_argument("zone", other)),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    None,

    Quit,
    /// Ends the session so the launcher starts a fresh compositor.
    RestartSession,
    ReloadConfig,
    /// Puts the lock screen up.
    Lock,
    Spawn(Vec<String>),

    SwitchVt(i32),

    CloseWindow,
    Focus(Direction),
    MoveWindow(Direction),
    FocusOutput(Direction),
    MoveWindowToOutput(Direction),

    Workspace(WorkspaceRef),
    MoveWindowToWorkspace {
        target: WorkspaceRef,
        follow: bool,
    },
    MoveWorkspaceToOutput(Direction),
    /// Appends a workspace to the focused output and switches to it.
    CreateWorkspace,
    /// Removes the active workspace; its windows move to a neighbour.
    RemoveWorkspace,

    /// A volume, brightness or media key.
    Control(Control),

    ToggleFloating,
    ToggleFullscreen,
    ToggleMaximize,
    /// Back, to the Android task window holding the keyboard. Anything else
    /// keeps the key: a browser's Alt+Left still goes back a page.
    AndroidBack,

    /// Flips the focused workspace between tiling and floating.
    ToggleWorkspaceMode,
    SetWorkspaceMode(WorkspaceMode),
    /// Parks the focused window on an edge, as a drag to that edge would.
    SnapWindow(SnapZone),
    /// Dismisses an open application menu.
    CloseMenu,

    OpenWorkspaceView,
    CloseWorkspaceView,

    /// Shows the agent workspace with this number, counted from 1 in Space Control order.
    AgentWorkspace(usize),
    /// Takes over the agent workspace the focused monitor shows.
    TakeOverAgentWorkspace,
    /// Takes the focused monitor back from the agent workspace it shows.
    LeaveAgentWorkspace,
    /// Takes every agent's cursor and keyboard focus away: the user's panic
    /// button when an agent should stop right now.
    RevokeAgents,
    /// One chord for both, the way a dedicated mission-control key behaves.
    ToggleWorkspaceView,

    /// Raises the Alt+Tab strip, or moves its selection once it is up.
    WindowControlNext,
    WindowControlPrevious,
    /// Switches to the selected window and sinks the strip.
    WindowControlCommit,
    /// Sinks the strip without switching.
    WindowControlDismiss,

    /// Grow or shrink the master column by a fraction of the area.
    ResizeSplit(f64),
    /// Into or out of the master column.
    PromoteDemote,
    ResetSize,

    /// Unplugs a nested output, counted from 1, or plugs it back in.
    NestedDisconnect(u8),
    /// Closes or opens a pretend lid in a nested session.
    NestedLid(Lid),
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ParseActionError {
    #[error("empty action")]
    Empty,
    #[error("unknown action `{0}`")]
    UnknownAction(String),
    #[error("invalid {what} `{got}`")]
    BadArgument { what: &'static str, got: String },
    #[error("`{action}` needs a {what}")]
    MissingArgument { action: String, what: &'static str },
}

impl ParseActionError {
    fn bad_argument(what: &'static str, got: &str) -> Self {
        Self::BadArgument {
            what,
            got: got.to_owned(),
        }
    }
}

impl FromStr for Action {
    type Err = ParseActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut parts = s.split_whitespace();
        let name = parts.next().ok_or(ParseActionError::Empty)?;

        let arg = |what: &'static str, mut rest: std::str::SplitWhitespace<'_>| {
            rest.next()
                .map(str::to_owned)
                .ok_or_else(|| ParseActionError::MissingArgument {
                    action: name.to_owned(),
                    what,
                })
        };

        match name {
            "none" => Ok(Self::None),
            "quit" | "exit" => Ok(Self::Quit),
            "restart-session" => Ok(Self::RestartSession),
            "reload-config" => Ok(Self::ReloadConfig),
            "lock" => Ok(Self::Lock),

            "spawn" => {
                let argv: Vec<String> = parts.map(str::to_owned).collect();
                if argv.is_empty() {
                    Err(ParseActionError::MissingArgument {
                        action: name.to_owned(),
                        what: "program",
                    })
                } else {
                    Ok(Self::Spawn(argv))
                }
            }

            // Ctrl+Alt+F<n> is wired up unconditionally in the keyboard filter;
            // this spelling exists so a config can put a VT on another chord.
            "switch-vt" => {
                let raw = arg("vt", parts)?;
                let vt: i32 = raw
                    .parse()
                    .map_err(|_| ParseActionError::bad_argument("vt", &raw))?;
                Ok(Self::SwitchVt(vt))
            }

            "close-window" | "close" => Ok(Self::CloseWindow),
            "focus" => Ok(Self::Focus(arg("direction", parts)?.parse()?)),
            "move" | "move-window" => Ok(Self::MoveWindow(arg("direction", parts)?.parse()?)),
            "focus-output" => Ok(Self::FocusOutput(arg("direction", parts)?.parse()?)),
            "move-to-output" => Ok(Self::MoveWindowToOutput(arg("direction", parts)?.parse()?)),
            "move-workspace-to-output" => Ok(Self::MoveWorkspaceToOutput(
                arg("direction", parts)?.parse()?,
            )),

            "workspace" => Ok(Self::Workspace(arg("workspace", parts)?.parse()?)),
            "create-workspace" | "new-workspace" => Ok(Self::CreateWorkspace),
            "remove-workspace" => Ok(Self::RemoveWorkspace),
            "volume" | "mic" | "brightness" | "kbd-brightness" | "media" => {
                let argument = arg("argument", parts)?;
                Control::parse(name, &argument)
                    .map(Self::Control)
                    .map_err(|_| ParseActionError::bad_argument("control", &argument))
            }
            "move-to-workspace" => {
                let target: WorkspaceRef = arg("workspace", parts.clone())?.parse()?;
                // Opt-in: being yanked along with the window is surprising.
                let follow = parts.skip(1).any(|token| token == "follow");
                Ok(Self::MoveWindowToWorkspace { target, follow })
            }

            "toggle-float" | "toggle-floating" => Ok(Self::ToggleFloating),
            "toggle-fullscreen" => Ok(Self::ToggleFullscreen),
            "toggle-maximize" => Ok(Self::ToggleMaximize),
            "android-back" => Ok(Self::AndroidBack),

            "toggle-mode" | "toggle-workspace-mode" => Ok(Self::ToggleWorkspaceMode),
            "set-mode" => Ok(Self::SetWorkspaceMode(parse_mode(&arg("mode", parts)?)?)),
            "snap" => Ok(Self::SnapWindow(parse_zone(&arg("zone", parts)?)?)),
            "close-menu" => Ok(Self::CloseMenu),

            "open-workspace-view" => Ok(Self::OpenWorkspaceView),
            "agent-workspace" => {
                let argument = arg("number", parts)?;
                match argument.parse::<usize>() {
                    Ok(number) if number >= 1 => Ok(Self::AgentWorkspace(number)),
                    _ => Err(ParseActionError::bad_argument("number", &argument)),
                }
            }
            "take-over-agent-workspace" => Ok(Self::TakeOverAgentWorkspace),
            "leave-agent-workspace" => Ok(Self::LeaveAgentWorkspace),
            "revoke-agents" => Ok(Self::RevokeAgents),
            "close-workspace-view" => Ok(Self::CloseWorkspaceView),
            "toggle-workspace-view" => Ok(Self::ToggleWorkspaceView),
            "window-control-next" => Ok(Self::WindowControlNext),
            "window-control-previous" => Ok(Self::WindowControlPrevious),
            "window-control-commit" => Ok(Self::WindowControlCommit),
            "window-control-dismiss" => Ok(Self::WindowControlDismiss),

            "resize-split" => {
                let raw = arg("fraction", parts)?;
                let fraction: f64 = raw
                    .parse()
                    .map_err(|_| ParseActionError::bad_argument("fraction", &raw))?;
                Ok(Self::ResizeSplit(fraction))
            }
            "promote" | "demote" => Ok(Self::PromoteDemote),
            "reset-size" => Ok(Self::ResetSize),
            "nested-disconnect" => {
                let raw = arg("output", parts)?;
                let number: u8 = raw
                    .parse()
                    .map_err(|_| ParseActionError::bad_argument("output", &raw))?;
                Ok(Self::NestedDisconnect(number))
            }
            "nested-lid" => match arg("state", parts)?.as_str() {
                "closed" => Ok(Self::NestedLid(Lid::Closed)),
                "open" => Ok(Self::NestedLid(Lid::Open)),
                other => Err(ParseActionError::bad_argument("state", other)),
            },

            other => Err(ParseActionError::UnknownAction(other.to_owned())),
        }
    }
}

impl From<Direction> for crate::layout::Direction {
    fn from(dir: Direction) -> Self {
        match dir {
            Direction::Left => Self::Left,
            Direction::Right => Self::Right,
            Direction::Up => Self::Up,
            Direction::Down => Self::Down,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Action {
        s.parse()
            .unwrap_or_else(|err| panic!("`{s}` failed to parse: {err}"))
    }

    #[test]
    fn parses_bare_actions() {
        assert_eq!(parse("quit"), Action::Quit);
        assert_eq!(parse("restart-session"), Action::RestartSession);
        assert_eq!(parse("close-window"), Action::CloseWindow);
        assert_eq!(parse("toggle-fullscreen"), Action::ToggleFullscreen);
        assert_eq!(parse("create-workspace"), Action::CreateWorkspace);
        assert_eq!(parse("agent-workspace 2"), Action::AgentWorkspace(2));
        assert_eq!(
            parse("take-over-agent-workspace"),
            Action::TakeOverAgentWorkspace
        );
        assert_eq!(parse("revoke-agents"), Action::RevokeAgents);
        assert_eq!(parse("remove-workspace"), Action::RemoveWorkspace);
        assert_eq!(parse("android-back"), Action::AndroidBack);
    }

    #[test]
    fn hardware_controls_take_their_argument() {
        assert_eq!(
            parse("volume -5"),
            Action::Control(Control::Volume(Step(-5)))
        );
        assert_eq!(
            parse("media next"),
            Action::Control(Control::Media(MediaCommand::Next))
        );
        assert!("volume".parse::<Action>().is_err());
        assert!("brightness bright".parse::<Action>().is_err());
    }

    #[test]
    fn spawn_collects_argv() {
        assert_eq!(
            parse("spawn foot -e nvim"),
            Action::Spawn(vec!["foot".into(), "-e".into(), "nvim".into()])
        );
    }

    #[test]
    fn spawn_without_a_program_is_an_error() {
        assert!("spawn".parse::<Action>().is_err());
    }

    #[test]
    fn nested_disconnect_takes_an_output_number() {
        assert_eq!(parse("nested-disconnect 2"), Action::NestedDisconnect(2));
        assert_eq!(parse("nested-lid closed"), Action::NestedLid(Lid::Closed));
        assert_eq!(parse("nested-lid open"), Action::NestedLid(Lid::Open));
        assert!("nested-disconnect".parse::<Action>().is_err());
        assert!("nested-disconnect winit-2".parse::<Action>().is_err());
    }

    #[test]
    fn switch_vt_takes_a_number() {
        assert_eq!(parse("switch-vt 3"), Action::SwitchVt(3));
        assert!("switch-vt".parse::<Action>().is_err());
        assert!("switch-vt tty3".parse::<Action>().is_err());
    }

    #[test]
    fn absolute_and_relative_workspaces_differ() {
        assert_eq!(
            parse("workspace 3"),
            Action::Workspace(WorkspaceRef::Index(3))
        );
        assert_eq!(
            parse("workspace +1"),
            Action::Workspace(WorkspaceRef::Relative(1))
        );
        assert_eq!(
            parse("workspace -2"),
            Action::Workspace(WorkspaceRef::Relative(-2))
        );
        assert_eq!(
            parse("workspace prev"),
            Action::Workspace(WorkspaceRef::Previous)
        );
    }

    #[test]
    fn follow_is_opt_in() {
        assert_eq!(
            parse("move-to-workspace 0"),
            Action::MoveWindowToWorkspace {
                target: WorkspaceRef::Index(0),
                follow: false
            }
        );
        assert_eq!(
            parse("move-to-workspace 0 follow"),
            Action::MoveWindowToWorkspace {
                target: WorkspaceRef::Index(0),
                follow: true
            }
        );
    }

    #[test]
    fn errors_name_the_offending_token() {
        let err = "focus sideways".parse::<Action>().unwrap_err();
        assert_eq!(err.to_string(), "invalid direction `sideways`");

        let err = "frobnicate".parse::<Action>().unwrap_err();
        assert_eq!(err.to_string(), "unknown action `frobnicate`");

        let err = "focus".parse::<Action>().unwrap_err();
        assert_eq!(err.to_string(), "`focus` needs a direction");
    }
}
