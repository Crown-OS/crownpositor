//! The operations a run is made of, and the generator that picks them.

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32) as u32
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Open,
    OpenFloating,
    OpenHung,
    OpenHinted,
    Close,
    CloseAnimated,
    Focus,
    FocusDirection,
    MoveDirection,
    ToggleFloating,
    ToggleFullscreen,
    ToggleMaximized,
    ClientFullscreen,
    ClientMaximize,
    ClientRestore,
    Snap,
    Minimize,
    Unminimize,
    Switch,
    SwitchBy,
    CreateWorkspace,
    RemoveWorkspace,
    MoveWorkspace,
    SendToWorkspace,
    ToggleMode,
    Grow,
    Promote,
    Plug,
    Unplug,
    Replug,
    ResizeOutput,
    ScaleOutput,
    PanelOnOutput,
    Pointer,
    DragBegin,
    DragEnd,
    ResizeBegin,
    ResizeEnd,
    Swipe,
    SwipeEnd,
    SwipeCancel,
    OverviewToggle,
    OverviewDrive,
    OverviewRelease,
    OverviewMotion,
    OverviewPress,
    OverviewLetGo,
    Frames,
    Scope,
    WindowToOutput,
    FocusedToOutput,
    WorkspaceToOutput,
    Gaps,
    Settle,
}

const KINDS: &[Kind] = &[
    Kind::Open,
    Kind::Open,
    Kind::Open,
    Kind::OpenFloating,
    Kind::OpenFloating,
    Kind::OpenHung,
    Kind::OpenHinted,
    Kind::Close,
    Kind::CloseAnimated,
    Kind::Focus,
    Kind::Focus,
    Kind::FocusDirection,
    Kind::MoveDirection,
    Kind::ToggleFloating,
    Kind::ToggleFullscreen,
    Kind::ToggleMaximized,
    Kind::ClientFullscreen,
    Kind::ClientMaximize,
    Kind::ClientRestore,
    Kind::Snap,
    Kind::Minimize,
    Kind::Unminimize,
    Kind::Switch,
    Kind::SwitchBy,
    Kind::CreateWorkspace,
    Kind::CreateWorkspace,
    Kind::RemoveWorkspace,
    Kind::MoveWorkspace,
    Kind::SendToWorkspace,
    Kind::ToggleMode,
    Kind::Grow,
    Kind::Promote,
    Kind::Plug,
    Kind::Plug,
    Kind::Unplug,
    Kind::Replug,
    Kind::ResizeOutput,
    Kind::ScaleOutput,
    Kind::PanelOnOutput,
    Kind::Pointer,
    Kind::Pointer,
    Kind::DragBegin,
    Kind::DragEnd,
    Kind::ResizeBegin,
    Kind::ResizeEnd,
    Kind::Swipe,
    Kind::Swipe,
    Kind::SwipeEnd,
    Kind::SwipeCancel,
    Kind::OverviewToggle,
    Kind::OverviewDrive,
    Kind::OverviewRelease,
    Kind::OverviewMotion,
    Kind::OverviewPress,
    Kind::OverviewLetGo,
    Kind::Frames,
    Kind::Frames,
    Kind::Scope,
    Kind::WindowToOutput,
    Kind::FocusedToOutput,
    Kind::WorkspaceToOutput,
    Kind::Gaps,
    Kind::Settle,
    Kind::Settle,
];

#[derive(Debug, Clone, Copy)]
pub struct Op {
    pub kind: Kind,
    pub a: u32,
    pub b: u32,
}

pub fn sequence(seed: u64, length: usize) -> Vec<Op> {
    let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    (0..length)
        .map(|_| Op {
            kind: KINDS[rng.next() as usize % KINDS.len()],
            a: rng.next() % 10_000,
            b: rng.next() % 10_000,
        })
        .collect()
}
