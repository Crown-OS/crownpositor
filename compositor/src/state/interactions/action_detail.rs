//! The name of an action for the `keybind_action` interaction: the spelling
//! of the keybind settings, without arguments. A spawn keeps only the file
//! name of its program, never its directory or its arguments.

use std::{borrow::Cow, path::Path};

use crate::{controls::Control, input::shortcuts::Action};

pub fn action_detail(action: &Action) -> Cow<'static, str> {
    let name = match action {
        Action::None => "none",
        Action::Quit => "quit",
        Action::RestartSession => "restart-session",
        Action::ReloadConfig => "reload-config",
        Action::Lock => "lock",
        Action::Spawn(argv) => return spawn_detail(argv),
        Action::SwitchVt(_) => "switch-vt",
        Action::CloseWindow => "close-window",
        Action::Focus(_) => "focus",
        Action::MoveWindow(_) => "move-window",
        Action::FocusOutput(_) => "focus-output",
        Action::MoveWindowToOutput(_) => "move-to-output",
        Action::Workspace(_) => "workspace",
        Action::AgentWorkspace(_) => "agent-workspace",
        Action::TakeOverAgentWorkspace => "take-over-agent-workspace",
        Action::LeaveAgentWorkspace => "leave-agent-workspace",
        Action::RevokeAgents => "revoke-agents",
        Action::MoveWindowToWorkspace { .. } => "move-to-workspace",
        Action::MoveWorkspaceToOutput(_) => "move-workspace-to-output",
        Action::CreateWorkspace => "create-workspace",
        Action::RemoveWorkspace => "remove-workspace",
        Action::Control(control) => control_detail(control),
        Action::ToggleFloating => "toggle-floating",
        Action::ToggleFullscreen => "toggle-fullscreen",
        Action::ToggleMaximize => "toggle-maximize",
        Action::AndroidBack => "android-back",
        Action::ToggleWorkspaceMode => "toggle-workspace-mode",
        Action::SetWorkspaceMode(_) => "set-mode",
        Action::SnapWindow(_) => "snap",
        Action::CloseMenu => "close-menu",
        Action::OpenWorkspaceView => "open-workspace-view",
        Action::CloseWorkspaceView => "close-workspace-view",
        Action::ToggleWorkspaceView => "toggle-workspace-view",
        Action::WindowControlNext => "window-control-next",
        Action::WindowControlPrevious => "window-control-previous",
        Action::WindowControlCommit => "window-control-commit",
        Action::WindowControlDismiss => "window-control-dismiss",
        Action::ResizeSplit(_) => "resize-split",
        Action::PromoteDemote => "promote",
        Action::ResetSize => "reset-size",
        Action::NestedDisconnect(_) => "nested-disconnect",
        Action::NestedLid(_) => "nested-lid",
    };
    Cow::Borrowed(name)
}

fn spawn_detail(argv: &[String]) -> Cow<'static, str> {
    let program = argv
        .first()
        .and_then(|program| Path::new(program).file_name())
        .map(|name| name.to_string_lossy());
    match program {
        Some(program) => Cow::Owned(format!("spawn {program}")),
        None => Cow::Borrowed("spawn"),
    }
}

fn control_detail(control: &Control) -> &'static str {
    match control {
        Control::Volume(_) | Control::ToggleMute => "volume",
        Control::ToggleMicMute => "mic",
        Control::Brightness(_) => "brightness",
        Control::KeyboardBrightness(_) => "kbd-brightness",
        Control::Media(_) => "media",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spawn_names_only_the_program_file() {
        let argv = ["/usr/bin/foot", "-e", "nvim", "secret.txt"].map(str::to_owned);
        assert_eq!(action_detail(&Action::Spawn(argv.to_vec())), "spawn foot");
        assert_eq!(action_detail(&Action::Spawn(Vec::new())), "spawn");
    }

    #[test]
    fn an_action_detail_has_no_arguments() {
        let workspace = "workspace 3"
            .parse::<Action>()
            .map(|action| action_detail(&action));
        assert_eq!(workspace.ok().as_deref(), Some("workspace"));
        let volume = "volume -5"
            .parse::<Action>()
            .map(|action| action_detail(&action));
        assert_eq!(volume.ok().as_deref(), Some("volume"));
    }
}
