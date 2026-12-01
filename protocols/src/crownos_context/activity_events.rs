//! The activity events, which carry the same counts for device input and for
//! injected input.

use crownos_protocols::context::v1::server::{
    crownos_context_manager_v1::CrownosContextManagerV1,
    crownos_context_window_v1::CrownosContextWindowV1,
};

use super::InputActivity;

/// The wire event that carries a bucket of input counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ActivityEvent {
    /// `input_activity`: the user's own devices, and injected input for a client
    /// before version 3.
    Input,
    /// `injected_activity`: injected input, from version 3.
    Injected,
}

pub(super) fn send_activity(
    manager: &CrownosContextManagerV1,
    window: Option<&CrownosContextWindowV1>,
    activity: &InputActivity,
    event: ActivityEvent,
) {
    let send = match event {
        ActivityEvent::Input => CrownosContextManagerV1::input_activity,
        ActivityEvent::Injected => CrownosContextManagerV1::injected_activity,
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
