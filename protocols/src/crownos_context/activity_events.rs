//! The activity events, which carry the same counts for device input and for
//! injected input.

use crownos_protocols::context::v1::server::{
    crownos_context_manager_v1::CrownosContextManagerV1,
    crownos_context_window_v1::CrownosContextWindowV1,
};

use super::InputActivity;

pub(super) fn send_activity(
    manager: &CrownosContextManagerV1,
    window: Option<&CrownosContextWindowV1>,
    activity: &InputActivity,
    injected: bool,
) {
    let send = if injected {
        CrownosContextManagerV1::injected_activity
    } else {
        CrownosContextManagerV1::input_activity
    };
    send(
        manager,
        window,
        activity.interval_ms,
        activity.text,
        activity.edit,
        activity.nav,
        activity.chords,
        activity.clicks,
        activity.scroll_ticks,
        activity.pointer_travel,
        activity.flags,
    );
}
