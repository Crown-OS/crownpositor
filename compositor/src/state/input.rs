use std::collections::HashSet;

use smithay::{
    input::keyboard::Keycode,
    utils::{Logical, Point},
};

use config::Config;

use crate::{
    input::capture::InputCaptureState,
    input::decoration::{FramePress, LastClick},
    input::keyboard::HeldControl,
    input::mouse::constraint::PointerLock,
    input::popup_grab::PopupGrabs,
    input::{
        shortcuts::{AppKeybinds, Bindings, GestureBindings, ModifierTap},
        trackpad::gestures::GestureState,
    },
    rendering::cursor::Cursor,
    shell::decoration::Control,
    utils::id::WindowId,
};

pub struct InputState {
    pub bindings: Bindings,
    /// Chords that applications registered through `crownos_keybind_v1`.
    pub app_keybinds: AppKeybinds,
    pub gesture_bindings: GestureBindings,
    pub gesture: GestureState,

    /// Keycodes whose press was intercepted, so the release can be swallowed
    /// too. Otherwise the client sees a release with no matching press and the
    /// app's modifier stays logically stuck down.
    pub intercepted: HashSet<Keycode>,
    /// A held volume or brightness key, stepping again on a timer.
    pub held_control: Option<HeldControl>,

    /// `Super` alone fires on release, and only if nothing else happened in
    /// between.
    pub modifier_tap: ModifierTap,

    /// Global logical coordinates, not per-output.
    pub pointer_location: Point<f64, Logical>,
    /// What the pointer looks like, and the theme it is drawn from. Owned here
    /// rather than per-output: the image cache is keyed on scale, so two
    /// monitors share every entry they have in common.
    pub cursor: Cursor,
    /// The pointer constraint in force, if any.
    pub pointer_lock: PointerLock,
    /// Client menus that close on a press outside of their client.
    pub popup_grabs: PopupGrabs,

    /// The window control the pointer is over, if any. Only the renderer reads
    /// it — a hovered control lifts rather than changing what a click does.
    pub hovered_control: Option<(WindowId, Control)>,
    /// A press on a control waiting for its release. A click that goes down on
    /// one control and comes up somewhere else is cancelled, as everywhere else.
    pub frame_press: Option<FramePress>,
    /// The last click on a titlebar, for spotting the second half of a double.
    pub last_frame_click: Option<LastClick>,
    /// A side-button press that went to an Android task window as Back, so
    /// its release is swallowed too.
    pub side_button_back: bool,
    /// `crownos_input_capture_v1`: armed edges, and the capture holding the
    /// seat, if any.
    pub capture: InputCaptureState,
    /// The injected touch point being emulated as the primary button.
    pub emulated_touch: Option<i32>,
    /// Keys and buttons injection holds down, released when a consent
    /// dialog opens.
    pub injected_held: protocols::crownos_input::HeldInput,
    /// The scale of the pinch Alt + scroll is emulating, while one is going.
    pub scroll_pinch_scale: Option<f64>,
}

impl InputState {
    pub fn new(config: &Config) -> Self {
        Self {
            bindings: Bindings::from_keybinds(
                &config.keybinds,
                crate::backend::Preference::detect(),
            ),
            app_keybinds: AppKeybinds::default(),
            gesture_bindings: GestureBindings::defaults(),
            gesture: GestureState::new(),
            intercepted: HashSet::new(),
            held_control: None,
            modifier_tap: ModifierTap::default(),
            pointer_location: (0.0, 0.0).into(),
            cursor: Cursor::new(&config.appearance.cursor_theme),
            pointer_lock: PointerLock::default(),
            popup_grabs: PopupGrabs::default(),
            hovered_control: None,
            frame_press: None,
            last_frame_click: None,
            side_button_back: false,
            capture: InputCaptureState::default(),
            emulated_touch: None,
            injected_held: protocols::crownos_input::HeldInput::default(),
            scroll_pinch_scale: None,
        }
    }
}
