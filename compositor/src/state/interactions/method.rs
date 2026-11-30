//! The words that go in the detail of an interaction, as
//! `crownos-context-v1.xml` names them.

/// How the user, an agent or a client got to a window or a workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchMethod {
    AltTab,
    Click,
    Hover,
    /// A bound chord or gesture ran an action.
    Keybind,
    /// A touchpad swipe the compositor follows itself.
    Gesture,
    Overview,
    Dock,
    Activation,
    WindowControl,
}

impl SwitchMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AltTab => "alt_tab",
            Self::Click => "click",
            Self::Hover => "hover",
            Self::Keybind => "keybind",
            Self::Gesture => "gesture",
            Self::Overview => "overview",
            Self::Dock => "dock",
            Self::Activation => "activation",
            Self::WindowControl => "window_control",
        }
    }
}

/// What asked a window to close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseMethod {
    Keybind,
    /// The close control of a frame the compositor draws.
    Decoration,
    WindowControl,
    /// The client closed its window without a request from the compositor.
    Client,
}

impl CloseMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Keybind => "keybind",
            Self::Decoration => "decoration",
            Self::WindowControl => "window_control",
            Self::Client => "client",
        }
    }
}
