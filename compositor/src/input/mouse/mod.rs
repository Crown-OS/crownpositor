pub mod constraint;
mod scroll_pinch;

use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, InputTime,
        PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
    },
    input::pointer::{AxisFrame, ButtonEvent, MotionEvent, RelativeMotionEvent},
    utils::{Logical, Point, Rectangle, SERIAL_COUNTER, Serial},
    wayland::{
        seat::WaylandFocus,
        shell::wlr_layer::{KeyboardInteractivity, Layer},
    },
};

use crate::{
    handlers::seat::PointerFocusTarget,
    input::{decoration, mouse::constraint::ConstrainedMotion},
    shell::{monitor::Monitor, tile::Tile},
    state::{State, interactions::SwitchMethod},
    utils::id::WindowId,
};

/// Linux's `BTN_SIDE`, the thumb button browsers take as Back.
const SIDE_BUTTON: u32 = 0x113;

impl State {
    /// Absolute motion, from winit and touchscreens. Transforms against the
    /// output the pointer is on, not whichever one comes first.
    pub(super) fn on_pointer_motion_absolute<I: InputBackend>(
        &mut self,
        event: I::PointerMotionAbsoluteEvent,
    ) {
        let Some(geometry) = self
            .shell
            .monitor_at(self.input.pointer_location)
            .or_else(|| self.shell.focused_monitor())
            .map(Monitor::geometry)
        else {
            return;
        };

        let location = event.position_transformed(geometry.size) + geometry.loc.to_f64();

        self.motion(&pointer_serial_time::<I>(&event), location, None);
    }

    /// Relative motion, from libinput. Always forwarded as
    /// `zwp_relative_pointer_v1` too, which is what mouse-look reads.
    pub(super) fn on_pointer_motion<I: InputBackend>(&mut self, event: I::PointerMotionEvent) {
        let relative = RelativeMotionEvent {
            delta: event.delta(),
            delta_unaccel: event.delta_unaccel(),
            time: event.time(),
        };
        let wanted = self.input.pointer_location + relative.delta;

        match self.constrain_motion(wanted) {
            ConstrainedMotion::Locked => self.locked_motion(&relative),
            ConstrainedMotion::To(location) => {
                let location = self.clamp_to_outputs(location);
                self.motion(&pointer_serial_time::<I>(&event), location, Some(&relative));
            }
        }
    }

    /// Moves the pointer straight to `location`, as absolute motion would:
    /// injected absolute input and a released input capture arrive here.
    pub(crate) fn warp_pointer(&mut self, location: Point<f64, Logical>, time: InputTime) {
        self.motion(&(SERIAL_COUNTER.next_serial(), time), location, None);
    }

    /// Absolute motion that a nested backend has already placed in the
    /// layout. It skips `process_input_event`, so it keeps that path's
    /// activity, input-capture and lock-screen rules itself.
    pub(crate) fn on_placed_pointer_motion(
        &mut self,
        location: Point<f64, Logical>,
        time: InputTime,
    ) {
        self.note_user_activity();
        if self.input.capture.is_active() {
            return;
        }
        if self.shell.lock_screen.is_active() {
            self.lock_screen_pointer(Some((location, time)));
            return;
        }
        self.warp_pointer(location, time);
    }

    /// A locked pointer does not move and draws nothing, so there is no
    /// redraw: the client alone hears about it.
    fn locked_motion(&mut self, relative: &RelativeMotionEvent) {
        let Some(pointer) = self.wayland.seat.get_pointer() else {
            return;
        };
        let under = self.shell.pointer_focus_under(self.input.pointer_location);
        pointer.relative_motion(self, under, relative);
        pointer.frame(self);
    }

    fn motion(
        &mut self,
        (serial, time): &(Serial, InputTime),
        location: Point<f64, Logical>,
        relative: Option<&RelativeMotionEvent>,
    ) {
        let Some(pointer) = self.wayland.seat.get_pointer() else {
            return;
        };

        self.end_scroll_pinch(*time);

        let previous = self.input.pointer_location;
        self.input.pointer_location = location;
        self.shell.focus_at(location);

        // An open menu owns the pointer while it is inside it: highlighting
        // follows the cursor and no client hears a thing.
        if self.shell.menus.contains(location) {
            self.on_menu_motion();
            self.queue_redraw_at(previous);
            self.queue_redraw_at(location);
            return;
        }

        // And an open overview owns it the same way: the thumbnails highlight
        // under the cursor and the windows they stand for hear nothing.
        let mode_took_it = self.overview_motion(location)
            || self.window_control_motion(location)
            || self.mode_owns_input();
        if mode_took_it || (!pointer.is_grabbed() && self.agent_view_motion(location)) {
            // A watched agent workspace takes the pointer from the client under
            // it now, so nothing later in this dispatch reaches that client.
            if !mode_took_it {
                self.update_pointer_focus();
            }
            self.queue_redraw_at(previous);
            self.queue_redraw_at(location);
            return;
        }

        let under = self.shell.pointer_focus_under(location);
        let on_frame = under
            .as_ref()
            .is_some_and(|(target, _)| target.is_decoration());
        self.track_frame_hover(on_frame);
        if !pointer.is_grabbed() && self.config.current.compositor.focus_follows_mouse {
            self.focus_window_under_hover(under.as_ref().map(|(target, _)| target));
        }

        pointer.motion(
            self,
            under.clone(),
            &MotionEvent {
                location,
                serial: *serial,
                time: *time,
            },
        );
        if let Some(relative) = relative {
            pointer.relative_motion(self, under, relative);
        }
        pointer.frame(self);
        self.carry_toplevel_to(location);
        // A grab owns the cursor for its duration, and so does a client
        // holding an implicit grab from a press that started inside it.
        if !pointer.is_grabbed() {
            self.track_frame_cursor(on_frame);
        }
        self.refresh_pointer_constraint();

        // The compositor draws the cursor, so a mouse move is damage like any
        // other. Both ends of the move: the output the pointer left still has
        // the old image on it. `queue` is idempotent, so a move within one
        // output costs one frame, not two.
        self.queue_redraw_at(previous);
        self.queue_redraw_at(location);
    }

    /// Keeps the pointer on a monitor.
    ///
    /// Not inside their *union*: once outputs can be arranged in two
    /// dimensions that union stops being a rectangle, and an L-shaped layout
    /// has a hole in its bounding box where nothing is drawn. A pointer that
    /// has left every output is pulled to the nearest point on the nearest
    /// one instead.
    pub(crate) fn clamp_to_outputs(&self, location: Point<f64, Logical>) -> Point<f64, Logical> {
        let mut nearest: Option<(f64, Point<f64, Logical>)> = None;

        for geometry in self.shell.shown_monitors().map(Monitor::geometry) {
            let clamped = clamp_to_rectangle(location, geometry);
            if clamped == location {
                return location;
            }

            let offset = clamped - location;
            let distance = offset.x * offset.x + offset.y * offset.y;
            if nearest.is_none_or(|(best, _)| distance < best) {
                nearest = Some((distance, clamped));
            }
        }

        nearest.map_or(location, |(_, clamped)| clamped)
    }

    pub(super) fn on_pointer_button<I: InputBackend>(&mut self, event: I::PointerButtonEvent) {
        let Some(pointer) = self.wayland.seat.get_pointer() else {
            return;
        };

        let serial = SERIAL_COUNTER.next_serial();
        let state = event.state();
        if state == ButtonState::Pressed {
            self.input.app_keybinds.cancel_modifier_chord();
            self.input.modifier_tap.spoil();
        }
        if self.popup_grab_takes(event.button_code(), state) {
            return;
        }

        // Before any other return, so that no release can leave the mark set
        // and swallow the release of a later press.
        if self.is_release_of_side_button_back(event.button_code(), state) {
            return;
        }

        // A press while a menu is open belongs to the menu: inside it, to
        // whichever row it landed on; outside, to dismissing it. Either way no
        // client sees the click, which is what makes clicking away from a menu
        // close it rather than doing two things at once.
        if state == ButtonState::Pressed
            && !pointer.is_grabbed()
            && self.shell.menus.open().is_some()
        {
            if self.shell.menus.contains(self.input.pointer_location) {
                self.on_menu_press();
            } else {
                self.dismiss_menu();
            }
            return;
        }

        // A release whose press a watched agent workspace took goes back to
        // it, wherever the pointer is now.
        let at = self.input.pointer_location;
        if state == ButtonState::Released && self.agent_view_release(at, event.button_code()) {
            return;
        }

        // A click in the overview picks a window or a workspace, or drops a
        // window it was carrying. None of it reaches a client.
        if !pointer.is_grabbed() {
            let taken = match state {
                ButtonState::Pressed => self.overview_press(at),
                ButtonState::Released => self.overview_release(at) || self.window_control_click(at),
            };
            if taken || self.mode_owns_input() {
                return;
            }
            if state == ButtonState::Pressed && self.agent_view_press(at, event.button_code()) {
                return;
            }
        }

        if state == ButtonState::Pressed
            && self.side_button_as_back(event.button_code(), pointer.is_grabbed())
        {
            return;
        }

        // Which frame the click belongs to, decided before the dispatch and
        // acted on after it: a frame click can start a move grab, and smithay
        // holds the pointer's lock for the whole of `PointerHandle::button`.
        //
        // A release goes to whichever frame armed the press even when the
        // pointer has since left it — having left is exactly what cancels the
        // click, and the frame is the only thing that can say so.
        let on_left = !pointer.is_grabbed() && event.button_code() == decoration::LEFT_BUTTON;
        let frame = match state {
            ButtonState::Pressed => on_left.then(|| self.frame_under_pointer()).flatten(),
            ButtonState::Released => frame_released(event.button_code(), self.input.frame_press),
        };

        if state == ButtonState::Pressed && !pointer.is_grabbed() && frame.is_none() {
            self.focus_under_pointer();
        }

        // Still dispatched even for a frame, so the seat's own record of which
        // buttons are down stays honest — the `Decoration` target forwards
        // nothing, so no client hears it.
        pointer.button(
            self,
            &ButtonEvent {
                button: event.button_code(),
                state,
                serial,
                time: event.time(),
            },
        );
        pointer.frame(self);

        if let Some(window) = frame {
            self.on_frame_click(window, state, serial);
        }
    }

    /// Focus follows the mouse: the window under the pointer takes the
    /// keyboard as soon as the pointer reaches it.
    fn focus_window_under_hover(&mut self, under: Option<&PointerFocusTarget>) {
        let Some(id) = under
            .and_then(PointerFocusTarget::window)
            .and_then(|window| self.window_id_of(window))
        else {
            return;
        };
        if self.shell.focused_window_id() == Some(id) || self.input.popup_grabs.is_open() {
            return;
        }
        self.note_switch(SwitchMethod::Hover, self.interaction_origin());
        self.shell.focus_window(id);
        self.shell.focus_layer(None);
        self.update_keyboard_focus();
    }

    /// A press of the side button over an Android task window is Back for
    /// it, and neither half of the click reaches the window. Returns whether
    /// it was.
    fn side_button_as_back(&mut self, button: u32, grabbed: bool) -> bool {
        if button != SIDE_BUTTON {
            return false;
        }
        let window = if grabbed {
            None
        } else {
            self.android_window_under_pointer()
        };
        self.input.side_button_back = window.is_some();
        let Some(id) = window else {
            return false;
        };
        self.send_android_back(id);
        true
    }

    /// Whether this is the release of a side-button press that went as Back.
    /// Clears the mark.
    fn is_release_of_side_button_back(&mut self, button: u32, state: ButtonState) -> bool {
        button == SIDE_BUTTON
            && state == ButtonState::Released
            && std::mem::take(&mut self.input.side_button_back)
    }

    /// The Android task window the pointer is over, frame included.
    fn android_window_under_pointer(&self) -> Option<WindowId> {
        let (target, _) = self
            .shell
            .pointer_focus_under(self.input.pointer_location)?;
        let id = self.window_id_of(target.window()?)?;
        self.shell
            .tile(id)
            .is_some_and(Tile::is_android)
            .then_some(id)
    }

    /// The window whose frame the pointer is over, by id.
    fn frame_under_pointer(&self) -> Option<WindowId> {
        let (target, _) = self
            .shell
            .pointer_focus_under(self.input.pointer_location)?;
        if !target.is_decoration() {
            return None;
        }
        self.window_id_of(target.window()?)
    }

    pub(super) fn on_pointer_axis<I: InputBackend>(&mut self, event: I::PointerAxisEvent) {
        let Some(pointer) = self.wayland.seat.get_pointer() else {
            return;
        };
        self.input.app_keybinds.cancel_modifier_chord();
        self.input.modifier_tap.spoil();

        let source = event.source();
        let mut frame = AxisFrame::new(event.time()).source(source);
        for axis in [Axis::Horizontal, Axis::Vertical] {
            frame = scroll_axis(frame, axis, event.amount(axis), event.amount_v120(axis));
        }
        let (horizontal, vertical) = frame.axis;
        if self.scroll_as_pinch(vertical, event.time()) {
            return;
        }

        let scrolled = horizontal + vertical;
        if scrolled != 0.0
            && self.overview_scroll_bar(
                pointer.current_location(),
                scrolled,
                source == AxisSource::Wheel,
            )
        {
            return;
        }

        pointer.axis(self, frame);
        pointer.frame(self);
    }

    /// Hands focus to whatever the pointer pressed on: a window, or a layer
    /// surface that asked for the keyboard `on_demand`.
    ///
    /// Only the *model* is moved here. `update_keyboard_focus` turns that into
    /// the seat's focus and `Shell::refresh` into the activation state, so a
    /// click and a keybinding cannot disagree about who is focused.
    pub(in crate::input) fn focus_under_pointer(&mut self) {
        let Some(pointer) = self.wayland.seat.get_pointer() else {
            return;
        };

        let location = pointer.current_location();
        let under = self
            .shell
            .pointer_focus_under(location)
            .map(|(target, _)| target);

        match under {
            // The frame handles its own press, focus included: it has to raise
            // the window *before* deciding whether the click was a control or
            // the start of a drag.
            Some(PointerFocusTarget::Decoration { .. }) => {}

            Some(PointerFocusTarget::Window { window, .. }) => {
                if let Some(id) = window
                    .wl_surface()
                    .and_then(|surface| self.shell.window_id(&surface))
                {
                    self.note_switch(SwitchMethod::Click, self.interaction_origin());
                    self.shell.focus_window(id);
                    // A raise of the focused window tells no client anything,
                    // so no commit would bring it to the screen.
                    self.queue_redraw_at(location);
                }
                self.shell.focus_layer(None);
            }

            // A press on a layer surface only moves the keyboard if the surface
            // asked for it: `on_demand` means "when the user interacts with me",
            // and `none` means never. An `exclusive` surface already holds the
            // keyboard without being clicked, so it needs nothing here either.
            //
            // Window focus is deliberately left where it was. Clearing it would
            // unfocus the terminal the user is typing into every time they
            // reach for the panel or click the wallpaper.
            //
            // A press on the desktop itself, a wallpaper or a widget under the
            // windows, moves the keyboard to that monitor's workspace; a press
            // on a panel over the windows does not.
            Some(PointerFocusTarget::LayerShell { layer, .. }) => {
                if matches!(layer.layer(), Layer::Background | Layer::Bottom) {
                    self.focus_keyboard_on_monitor_at(location);
                }
                let on_demand =
                    layer.cached_state().keyboard_interactivity == KeyboardInteractivity::OnDemand;
                if on_demand {
                    self.shell.focus_layer(Some(layer));
                }
            }

            None => self.focus_keyboard_on_monitor_at(location),

            // The lock surface already holds the keyboard; nothing to move.
            Some(PointerFocusTarget::LockScreen { .. }) => {}
        }

        self.update_keyboard_focus();
    }
}

impl State {
    fn focus_keyboard_on_monitor_at(&mut self, location: Point<f64, Logical>) {
        if let Some(output) = self.shell.monitor_at(location).map(Monitor::id) {
            self.shell.focus_keyboard_on(output);
        }
    }
}

/// Which frame a release goes to: the one with an armed control, and only for
/// the button that arms one.
fn frame_released(button: u32, armed: Option<decoration::FramePress>) -> Option<WindowId> {
    armed
        .filter(|_| button == decoration::LEFT_BUTTON)
        .map(|press| press.window)
}

fn pointer_serial_time<I: InputBackend>(event: &impl Event<I>) -> (Serial, InputTime) {
    (SERIAL_COUNTER.next_serial(), event.time())
}

/// The closest point inside `rectangle`.
///
/// The far edge is exclusive: a pointer exactly on it is outside the output,
/// so nothing would be under it.
fn clamp_to_rectangle(
    location: Point<f64, Logical>,
    rectangle: Rectangle<i32, Logical>,
) -> Point<f64, Logical> {
    let min_x = rectangle.loc.x as f64;
    let min_y = rectangle.loc.y as f64;
    let max_x = (min_x + rectangle.size.w as f64 - 1.0).max(min_x);
    let max_y = (min_y + rectangle.size.h as f64 - 1.0).max(min_y);

    Point::from((
        location.x.clamp(min_x, max_x),
        location.y.clamp(min_y, max_y),
    ))
}

/// Logical pixels, with a wheel that reports only notches counted at 15 a notch.
impl State {
    /// A wheel notch moves the strip's row by one window; a touchpad drags it
    /// and lets go when the fingers lift. Down and right both mean onwards.
    pub(in crate::input) fn on_window_control_axis<I: InputBackend>(
        &mut self,
        event: I::PointerAxisEvent,
    ) {
        let notches: f64 = [Axis::Horizontal, Axis::Vertical]
            .into_iter()
            .filter_map(|axis| event.amount_v120(axis))
            .sum::<f64>()
            / 120.0;
        let pixels: f64 = [Axis::Horizontal, Axis::Vertical]
            .into_iter()
            .map(|axis| event.amount(axis).unwrap_or(0.0))
            .sum();
        let discrete = notches != 0.0;
        let stopped = !discrete && pixels == 0.0 && event.source() == AxisSource::Finger;
        self.window_control_scroll(if discrete { notches } else { pixels }, discrete, stopped);
    }
}

fn scroll_axis(frame: AxisFrame, axis: Axis, amount: Option<f64>, v120: Option<f64>) -> AxisFrame {
    // An absent axis has no update. Only an explicit zero ends finger motion.
    let Some(value) = amount.or_else(|| v120.map(|steps| steps * 15.0 / 120.0)) else {
        return frame;
    };
    if value == 0.0 {
        return if frame.source == Some(AxisSource::Finger) {
            frame.stop(axis)
        } else {
            frame
        };
    }
    let frame = frame.value(axis, value);
    match v120 {
        Some(steps) => frame.v120(axis, steps as i32),
        None => frame,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::decoration::Control;

    const RIGHT_BUTTON: u32 = 0x111;

    #[test]
    fn only_the_left_button_finishes_a_click_on_a_frame() {
        let window = WindowId::next();
        let armed = Some(decoration::FramePress {
            window,
            control: Control::Close,
        });
        assert_eq!(frame_released(RIGHT_BUTTON, armed), None);
        assert_eq!(frame_released(decoration::LEFT_BUTTON, armed), Some(window));
        assert_eq!(frame_released(decoration::LEFT_BUTTON, None), None);
    }

    #[test]
    fn a_missing_scroll_axis_does_not_stop_the_gesture() {
        let frame = AxisFrame::new(InputTime::from_micros(0)).source(AxisSource::Finger);
        let frame = scroll_axis(frame, Axis::Horizontal, None, None);
        let frame = scroll_axis(frame, Axis::Vertical, Some(0.25), None);
        assert_eq!(frame.axis, (0.0, 0.25));
        assert_eq!(frame.stop, (false, false));
        let frame = scroll_axis(frame, Axis::Horizontal, Some(0.0), None);
        assert_eq!(frame.stop, (true, false));
    }

    #[test]
    fn wheel_steps_still_supply_pixels_and_discrete_motion() {
        let frame = AxisFrame::new(InputTime::from_micros(0)).source(AxisSource::Wheel);
        let frame = scroll_axis(frame, Axis::Horizontal, None, Some(-60.0));
        let frame = scroll_axis(frame, Axis::Vertical, Some(0.0), None);
        assert_eq!(frame.axis, (-7.5, 0.0));
        assert_eq!(frame.v120, Some((-60, 0)));
        assert_eq!(frame.stop, (false, false));
    }

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn a_point_inside_is_left_alone() {
        let output = rect(0, 0, 1920, 1080);
        let inside = Point::from((100.0, 100.0));
        assert_eq!(clamp_to_rectangle(inside, output), inside);
    }

    #[test]
    fn the_far_edge_is_exclusive() {
        let output = rect(0, 0, 1920, 1080);
        let clamped = clamp_to_rectangle(Point::from((5000.0, 5000.0)), output);
        assert_eq!(clamped, Point::from((1919.0, 1079.0)));
    }

    #[test]
    fn a_point_before_the_origin_lands_on_it() {
        let output = rect(1920, 0, 1920, 1080);
        let clamped = clamp_to_rectangle(Point::from((0.0, -50.0)), output);
        assert_eq!(clamped, Point::from((1920.0, 0.0)));
    }
}
