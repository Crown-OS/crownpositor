//! Per-device libinput defaults.
//!
//! libinput's own defaults are conservative and inherited from X11 — most
//! notably tap-to-click off, on the reasoning that a touchpad with a physical
//! button under it can always be clicked. Every laptop this compositor targets
//! expects the tap, so the default is flipped here rather than handed to a
//! setting: there is no reasonable machine on which the other answer is right.
//!
//! The mouse and trackpad settings of `input.ron` go to each pointer device:
//! sensitivity, natural scrolling, and for a mouse the acceleration.
//!
//! Applied on `DeviceAdded`, which is also where a hotplugged or VT-resumed
//! device comes back, so a touchpad plugged in mid-session is configured the
//! same as one present at boot. A change to `input.ron` applies the settings
//! again to each pointer device that is plugged in.

use crownos_config::schema::Input;
use smithay::reexports::input::{AccelProfile, Device, DeviceCapability};

/// The `input.ron` sensitivity that is libinput's own default speed.
const DEFAULT_SENSITIVITY: f64 = 50.0;
const MAX_SENSITIVITY: f64 = 100.0;

/// The settings of one kind of pointer device.
struct PointerSettings {
    /// `None` keeps libinput's profile, as for a touchpad.
    acceleration: Option<bool>,
    natural_scroll: bool,
    sensitivity: f64,
}

/// Applies the compositor's defaults to a device that just appeared.
///
/// Only touchpads are touched. `config_tap_finger_count` is libinput's own
/// answer to "can this device tap at all" — zero for a mouse, a trackpoint or a
/// keyboard, and zero as well for the rare touchpad whose driver cannot report
/// taps — which makes it a sounder test than matching on device names.
pub fn apply_defaults(device: &mut Device) {
    if device.config_tap_finger_count() == 0 {
        return;
    }

    // Tap to click, and with it libinput's default finger mapping: one finger
    // is a left click, two a right click, three a middle click.
    if let Err(err) = device.config_tap_set_enabled(true) {
        tracing::warn!(
            ?err,
            device = %device.name(),
            "touchpad refused tap-to-click"
        );
        return;
    }

    // Tap-and-drag: a tap immediately followed by a press and a move drags
    // rather than clicking twice. It is the half of tap-to-click that selects
    // text and moves windows, and libinput leaves it on by default — set
    // explicitly so the pair is legible as one decision.
    if let Err(err) = device.config_tap_set_drag_enabled(true) {
        tracing::warn!(
            ?err,
            device = %device.name(),
            "touchpad refused tap-and-drag"
        );
    }

    tracing::info!(device = %device.name(), "tap-to-click enabled");
}

/// Applies the mouse or trackpad settings in `input` to `device`. Returns
/// false for a device that is not a pointer, which has nothing to apply.
pub fn apply_pointer_settings(device: &mut Device, input: &Input) -> bool {
    let settings = if is_touchpad(device) {
        PointerSettings {
            acceleration: None,
            natural_scroll: input.trackpad_natural_scroll,
            sensitivity: input.trackpad_sensitivity,
        }
    } else if device.has_capability(DeviceCapability::Pointer) {
        PointerSettings {
            acceleration: Some(input.mouse_acceleration),
            natural_scroll: input.mouse_natural_scroll,
            sensitivity: input.mouse_sensitivity,
        }
    } else {
        return false;
    };
    apply(device, &settings);
    true
}

fn is_touchpad(device: &Device) -> bool {
    device.config_tap_finger_count() > 0
}

fn apply(device: &mut Device, settings: &PointerSettings) {
    if device.config_accel_is_available() {
        if let Some(accelerated) = settings.acceleration {
            let profile = if accelerated {
                AccelProfile::Adaptive
            } else {
                AccelProfile::Flat
            };
            if let Err(err) = device.config_accel_set_profile(profile) {
                tracing::warn!(?err, device = %device.name(), "pointer refused the acceleration profile");
            }
        }
        if let Err(err) = device.config_accel_set_speed(accel_speed(settings.sensitivity)) {
            tracing::warn!(?err, device = %device.name(), "pointer refused the speed");
        }
    }
    if device.config_scroll_has_natural_scroll()
        && let Err(err) = device.config_scroll_set_natural_scroll_enabled(settings.natural_scroll)
    {
        tracing::warn!(?err, device = %device.name(), "pointer refused natural scrolling");
    }
}

/// libinput's speed, from -1 to 1, for a sensitivity from 0 to 100.
fn accel_speed(sensitivity: f64) -> f64 {
    let sensitivity = if sensitivity.is_finite() {
        sensitivity.clamp(0.0, MAX_SENSITIVITY)
    } else {
        DEFAULT_SENSITIVITY
    };
    sensitivity / DEFAULT_SENSITIVITY - 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitivity_maps_onto_the_libinput_speed() {
        assert_eq!(accel_speed(0.0), -1.0);
        assert_eq!(accel_speed(50.0), 0.0);
        assert_eq!(accel_speed(100.0), 1.0);
        assert_eq!(accel_speed(250.0), 1.0);
        assert_eq!(accel_speed(f64::NAN), 0.0);
    }
}
