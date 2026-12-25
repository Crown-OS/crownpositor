//! A touchpad swipe between workspaces. The monitor that has the focus when
//! the swipe starts leads until the fingers lift: it decides whether the band
//! tears and where the swipe lands, and each linked monitor follows that
//! decision so none of them can land elsewhere.

use crate::{
    shell::{Shell, monitor::Monitor},
    utils::id::OutputId,
};

impl Shell {
    pub fn is_swiping_workspaces(&self) -> bool {
        self.swipe_leader().is_some()
    }

    fn swipe_leader(&self) -> Option<OutputId> {
        self.focused_monitor()
            .filter(|monitor| monitor.is_swiping())
            .or_else(|| self.monitors().iter().find(|monitor| monitor.is_swiping()))
            .map(Monitor::id)
    }

    /// Hands the viewports of the focused monitor, and of the monitors linked
    /// to it, to the fingers.
    pub fn begin_workspace_swipe(&mut self) {
        if let Some(focused) = self.focused {
            self.each_linked_monitor(focused, Monitor::begin_switch_gesture);
        }
    }

    /// `travelled` is cumulative horizontal travel in pages, positive
    /// rightward.
    pub fn update_workspace_swipe(&mut self, travelled: f64) {
        let Some(leader) = self.swipe_leader() else {
            return;
        };
        let Some(torn) = self
            .monitor_by_id_mut(leader)
            .map(|monitor| monitor.update_switch_gesture(travelled))
        else {
            return;
        };
        for follower in self.followers_of(leader) {
            if let Some(monitor) = self.monitor_by_id_mut(follower) {
                monitor.follow_switch_gesture(travelled, torn);
            }
        }
    }

    /// Releases the swipe into its spring. `velocity` is in pages per second,
    /// positive rightward; returns whether the active workspace moved.
    pub fn end_workspace_swipe(&mut self, velocity: f64) -> bool {
        let Some(leader) = self.swipe_leader() else {
            return false;
        };
        let Some((moved, landed)) = self.monitor_by_id_mut(leader).map(|monitor| {
            let moved = monitor.end_switch_gesture(velocity);
            (moved, monitor.active_index())
        }) else {
            return false;
        };
        for follower in self.followers_of(leader) {
            if let Some(monitor) = self.monitor_by_id_mut(follower) {
                monitor.follow_switch_release(landed, velocity);
            }
        }
        // A monitor that is no longer linked to the leader has nothing to follow.
        self.cancel_workspace_swipe();
        moved
    }

    pub fn cancel_workspace_swipe(&mut self) {
        for monitor in &mut self.monitors {
            monitor.cancel_switch_gesture();
        }
    }

    fn followers_of(&self, leader: OutputId) -> Vec<OutputId> {
        let mut linked = self.linked(leader);
        linked.retain(|id| *id != leader);
        linked
    }
}
