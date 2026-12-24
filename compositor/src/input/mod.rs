pub mod capture;
pub mod decoration;
pub mod injected;
pub mod keyboard;
pub mod libinput;
pub mod mouse;
pub mod popup_grab;
pub mod shortcuts;
mod switch;
mod tablet;
pub mod trackpad;

use protocols::crownos_context::InteractionOrigin;
use smithay::backend::input::{InputBackend, InputEvent};

use crate::{
    input::trackpad::LinearSwipe,
    state::{State, activity::KeyCounting},
};

impl State {
    /// Counts the event for the context clients, in the bucket of its
    /// origin. Nothing is counted while the session is locked: those keys
    /// go to the lock screen, not to the window that had focus. Keys that go
    /// to a sensitive window are not counted.
    fn count_input_activity<I: InputBackend>(&mut self, event: &InputEvent<I>) {
        if self.shell.is_locked() {
            return;
        }
        let keys = if self.focus_is_sensitive() {
            KeyCounting::Withheld
        } else {
            KeyCounting::Counted
        };
        match self.interaction_origin() {
            InteractionOrigin::Injector => self.windows.injected_activity.observe(event, keys),
            _ => self.windows.activity.observe(event, keys),
        }
    }

    pub fn process_input_event<I: InputBackend>(&mut self, event: InputEvent<I>)
    where
        I::GestureSwipeUpdateEvent: LinearSwipe<I>,
    {
        if !matches!(
            event,
            InputEvent::DeviceAdded { .. } | InputEvent::DeviceRemoved { .. }
        ) {
            self.note_user_activity();
            self.note_input_origin();
            self.count_input_activity(&event);
        }
        match &event {
            InputEvent::SwitchToggle { event } => return self.on_switch_toggle::<I>(event),
            InputEvent::DeviceAdded { device } => self.on_switch_added::<I>(device),
            _ => {}
        }
        if self.capture_input_event(&event) {
            return;
        }
        if self.shell.lock_screen.is_active() && self.lock_screen_input(&event) {
            return;
        }
        match event {
            // A locked session has no workspaces to swipe between, no
            // overview to open and no client to pinch: the lock screen is all
            // there is.
            InputEvent::GestureSwipeBegin { .. }
            | InputEvent::GestureSwipeUpdate { .. }
            | InputEvent::GestureSwipeEnd { .. }
            | InputEvent::GesturePinchBegin { .. }
            | InputEvent::GesturePinchUpdate { .. }
            | InputEvent::GesturePinchEnd { .. }
            | InputEvent::GestureHoldBegin { .. }
            | InputEvent::GestureHoldEnd { .. }
                if self.shell.is_locked() => {}
            // The Alt+Tab strip scrolls its own row, before Alt turns the
            // scroll into a pinch.
            InputEvent::PointerAxis { event, .. } if self.window_control_is_open() => {
                self.on_window_control_axis::<I>(event)
            }
            // The overview owns the pointer while it is open. A scroll or a
            // pinch there is aimed at a thumbnail rather than at the window
            // inside it, and there is nothing a client could sensibly do with
            // either — motion, buttons and keys are turned away further in,
            // where the overview still has its own use for them.
            InputEvent::PointerAxis { .. }
            | InputEvent::GesturePinchBegin { .. }
            | InputEvent::GesturePinchUpdate { .. }
            | InputEvent::GesturePinchEnd { .. }
            | InputEvent::GestureHoldBegin { .. }
            | InputEvent::GestureHoldEnd { .. }
                if self.mode_owns_input() => {}
            // A watched agent workspace is a picture with one button on it: no scroll or
            // gesture begins or goes on under it. An end still goes out, cancelled, for a
            // client a grab kept the focus on; smithay sends none to one that saw no begin.
            InputEvent::PointerAxis { .. }
            | InputEvent::GesturePinchBegin { .. }
            | InputEvent::GesturePinchUpdate { .. }
            | InputEvent::GestureHoldBegin { .. }
                if self.pointer_over_agent_view(self.input.pointer_location) => {}
            InputEvent::Keyboard { event, .. } => self.on_keyboard_key::<I>(event),
            // Relative motion is what libinput produces; without this arm a DRM
            // session has no pointer at all.
            InputEvent::PointerMotion { event, .. } => self.on_pointer_motion::<I>(event),
            InputEvent::PointerMotionAbsolute { event, .. } => {
                self.on_pointer_motion_absolute::<I>(event)
            }
            InputEvent::PointerButton { event, .. } => self.on_pointer_button::<I>(event),
            InputEvent::PointerAxis { event, .. } => self.on_pointer_axis::<I>(event),
            InputEvent::GestureSwipeBegin { event, .. } => self.on_swipe_begin::<I>(event),
            InputEvent::GestureSwipeUpdate { event, .. } => self.on_swipe_update::<I>(event),
            InputEvent::GestureSwipeEnd { event, .. } => self.on_swipe_end::<I>(event),
            // Pinch belongs to the client: it is what a browser turns into page
            // zoom, and the compositor has no gesture of its own to spend it on.
            // These three arms hand it straight to `wp_pointer_gestures`.
            InputEvent::GesturePinchBegin { event, .. } => self.on_pinch_begin::<I>(event),
            InputEvent::GesturePinchUpdate { event, .. } => self.on_pinch_update::<I>(event),
            InputEvent::GesturePinchEnd { event, .. } => self.on_pinch_end::<I>(event),
            // Hold is a client's cue to stop a kinetic scroll under a resting
            // hand, so it takes the same route out.
            InputEvent::GestureHoldBegin { event, .. } => self.on_hold_begin::<I>(event),
            InputEvent::GestureHoldEnd { event, .. } => self.on_hold_end::<I>(event),
            InputEvent::DeviceAdded { device } => self.on_device_added::<I>(&device),
            InputEvent::DeviceRemoved { device } => self.on_device_removed::<I>(&device),
            InputEvent::TabletToolAxis { event, .. } => self.on_tablet_tool_axis::<I>(event),
            InputEvent::TabletToolProximity { event, .. } => {
                self.on_tablet_tool_proximity::<I>(event)
            }
            InputEvent::TabletToolTip { event, .. } => self.on_tablet_tool_tip::<I>(event),
            InputEvent::TabletToolButton { event, .. } => self.on_tablet_tool_button::<I>(event),
            // TODO: touch.
            _ => {}
        }
    }
}
