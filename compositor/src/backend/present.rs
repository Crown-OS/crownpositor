//! Everything a render pass owes clients besides pixels: frame callbacks,
//! presentation feedback, FIFO and commit-timing barriers, and the record of
//! which output each surface is mainly shown on, which all of those key off.

mod held_commits;
mod idle_callbacks;

use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use smithay::{
    backend::renderer::element::{
        RenderElementStates, default_primary_scanout_output_compare, utils::select_dmabuf_feedback,
    },
    desktop::{
        layer_map_for_output,
        utils::{
            OutputPresentationFeedback, send_frames_surface_tree,
            surface_presentation_feedback_flags_from_states, surface_primary_scanout_output,
            take_presentation_feedback_surface_tree, update_surface_primary_scanout_output,
            with_surfaces_surface_tree,
        },
    },
    output::Output,
    reexports::wayland_server::{
        Client, Resource, backend::ClientId, protocol::wl_surface::WlSurface,
    },
    utils::{Monotonic, Time},
    wayland::{
        commit_timing::CommitTimerBarrierStateUserData,
        compositor::{CompositorHandler, SurfaceAttributes, SurfaceData},
        dmabuf::DmabufFeedback,
        fifo::FifoBarrierCachedState,
    },
};

use crate::{
    rendering::cursor::Cursor,
    shell::{Shell, tile::Tile, workspace::Workspace},
    state::{CommonState, State},
    utils::mode::output_refresh_interval,
};

/// How often a surface nobody can see still hears a frame callback: enough to
/// keep it alive, not enough to cost anything.
const OCCLUDED_FRAME_THROTTLE: Duration = Duration::from_secs(1);

/// One refresh of one output, unique across outputs. Each surface gets what
/// paces its next frame at most once in it: a frame with no damage waits for no
/// vblank, so a client that commits nothing visible would otherwise commit and
/// render as fast as the CPU can loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefreshCycle(u64);

impl RefreshCycle {
    pub fn next() -> Self {
        static STARTED: AtomicU64 = AtomicU64::new(1);
        Self(STARTED.fetch_add(1, Ordering::Relaxed))
    }

    fn claim(self, last: &AtomicU64) -> bool {
        last.swap(self.0, Ordering::Relaxed) != self.0
    }
}

/// The cycle an output is in.
#[derive(Debug)]
pub struct CurrentCycle {
    cycle: RefreshCycle,
    began: Duration,
}

impl CurrentCycle {
    pub fn begin(now: Duration) -> Self {
        Self {
            cycle: RefreshCycle::next(),
            began: now,
        }
    }

    /// An idle output gets no vblank, so time ends its cycle as well. A client
    /// slower than the display would otherwise be answered only at the vblank
    /// of its own frame, and draw at half its rate.
    pub fn at(&mut self, now: Duration, refresh_interval: Duration) -> RefreshCycle {
        if now.saturating_sub(self.began) >= refresh_interval {
            *self = Self::begin(now);
        }
        self.cycle
    }
}

/// The last cycle a surface was answered in, zero before the first.
#[derive(Debug, Default)]
struct LastAnswered {
    callbacks: AtomicU64,
    barrier: AtomicU64,
}

fn callbacks_waiting(data: &SurfaceData) -> bool {
    !data
        .cached_state
        .get::<SurfaceAttributes>()
        .current()
        .frame_callbacks
        .is_empty()
}

/// Whether frame callbacks may go to a surface now. Only callbacks that wait
/// use up the cycle, so the first commit after a pause is answered at once.
fn may_answer_callbacks(data: &SurfaceData, cycle: RefreshCycle) -> bool {
    callbacks_waiting(data)
        && cycle.claim(
            &data
                .data_map
                .get_or_insert_threadsafe(LastAnswered::default)
                .callbacks,
        )
}

/// Clients whose held-back commits a barrier release lets through.
#[derive(Default)]
pub struct ReleasedClients(HashMap<ClientId, Client>);

impl ReleasedClients {
    fn insert(&mut self, surface: &WlSurface) {
        if let Some(client) = surface.client() {
            self.0.insert(client.id(), client);
        }
    }
}

impl State {
    /// Applies the commits the released barriers were holding back. Runs with
    /// no shell or backend borrow alive: it re-enters the commit handler.
    pub fn clear_blockers(&mut self, released: ReleasedClients) {
        let display_handle = self.common.display_handle.clone();
        for client in released.0.into_values() {
            self.client_compositor_state(&client)
                .blocker_cleared(self, &display_handle);
        }
    }
}

/// Every surface that can end up on `output`: all of its monitor's windows,
/// hidden workspaces included so they are known to be hidden, its layer
/// surfaces, its lock surface, and the cursor.
fn for_each_surface(
    shell: &Shell,
    output: &Output,
    cursor: &Cursor,
    processor: impl FnMut(&WlSurface, &SurfaceData),
) {
    for_each_surface_of(shell, output, cursor, |_| true, processor);
}

/// [`for_each_surface`], leaving out the windows `tiles` turns down.
fn for_each_surface_of(
    shell: &Shell,
    output: &Output,
    cursor: &Cursor,
    tiles: impl Fn(&Tile) -> bool,
    mut processor: impl FnMut(&WlSurface, &SurfaceData),
) {
    if let Some(monitor) = shell.monitor(output) {
        let windows = monitor.workspaces().iter().flat_map(Workspace::tiles);
        for tile in windows.filter(|tile| tiles(tile)) {
            tile.window().with_surfaces(&mut processor);
        }
    }
    for layer in layer_map_for_output(output).layers() {
        layer.with_surfaces(&mut processor);
    }
    if let Some(lock) = shell.session_lock.surface_on(output) {
        with_surfaces_surface_tree(lock.wl_surface(), &mut processor);
    }
    for surface in cursor.surfaces() {
        with_surfaces_surface_tree(surface, &mut processor);
    }
}

/// Records which output each surface was mainly shown on this frame. A
/// surface this frame did not show loses this output. A window frosted over
/// its resize is drawn from a canvas instead of its surfaces, and keeps the
/// output it had: a client throttled to the occluded rate would take a second
/// to draw at the size the frost is waiting for.
pub fn track_primary_scanout(
    shell: &Shell,
    output: &Output,
    cursor: &Cursor,
    states: &RenderElementStates,
) {
    let drawn_live = |tile: &Tile| tile.resize_blur().strength() == 0.0;
    for_each_surface_of(shell, output, cursor, drawn_live, |surface, data| {
        update_surface_primary_scanout_output(
            surface,
            output,
            data,
            None,
            states,
            default_primary_scanout_output_compare,
        );
    });
}

/// Lets through every `wp_commit_timer_v1` commit due by the time this frame
/// is shown. Returns whether the output has to draw its next refresh for a
/// later one. For a commit further away it sleeps until just before.
pub fn signal_commit_timers(
    common: &CommonState,
    shell: &Shell,
    output: &Output,
    cursor: &Cursor,
    presentation_time: Duration,
    released: &mut ReleasedClients,
) -> bool {
    let deadline = Time::<Monotonic>::from(presentation_time);
    let mut next_due: Option<Duration> = None;
    for_each_surface(shell, output, cursor, |surface, data| {
        let Some(barriers) = data.data_map.get::<CommitTimerBarrierStateUserData>() else {
            return;
        };
        let Ok(mut barriers) = barriers.lock() else {
            return;
        };
        if barriers.signal_until(deadline) {
            released.insert(surface);
        }
        let due = barriers
            .next_deadline()
            .map(|due| Time::<Monotonic>::from(due).into());
        next_due = [next_due, due].into_iter().flatten().min();
    });
    next_due.is_some_and(|due| {
        held_commits::draw_on_time(
            common,
            output,
            due,
            presentation_time,
            output_refresh_interval(output),
        )
    })
}

/// Releases the `wp_fifo_v1` barrier of everything this output shows, and of
/// everything no output shows, which must not stall forever.
pub fn signal_fifo_barriers(
    shell: &Shell,
    output: &Output,
    cursor: &Cursor,
    cycle: RefreshCycle,
    released: &mut ReleasedClients,
) {
    for_each_surface(shell, output, cursor, |surface, data| {
        if surface_primary_scanout_output(surface, data).is_some_and(|primary| primary != *output) {
            return;
        }
        let mut state = data.cached_state.get::<FifoBarrierCachedState>();
        let waiting = &mut state.current().barrier;
        let last = data
            .data_map
            .get_or_insert_threadsafe(LastAnswered::default);
        if waiting.is_none() || !cycle.claim(&last.barrier) {
            return;
        }
        if let Some(barrier) = waiting.take() {
            barrier.signal();
            released.insert(surface);
        }
    });
}

/// What lets clients draw their *next* frame: at the output's rate for what it
/// shows, throttled for what nothing shows.
pub fn send_frame_callbacks(
    shell: &Shell,
    output: &Output,
    cursor: &Cursor,
    common: &CommonState,
    cycle: RefreshCycle,
) {
    let now = common.start_time.elapsed();
    let throttle = Some(OCCLUDED_FRAME_THROTTLE);
    send_frames_on_output(shell, output, now, throttle, |surface, data, resizing| {
        // A transfer clears the previous output. The resize canvas hides
        // the live surface until the client draws at the new size.
        let primary = surface_primary_scanout_output(surface, data)
            .or_else(|| resizing.then(|| output.clone()));
        if primary.is_none() && callbacks_waiting(data) {
            idle_callbacks::schedule(common, output);
        }
        primary.filter(|primary| primary != output || may_answer_callbacks(data, cycle))
    });
    // A client's cursor surface is in neither the shell model nor the layer
    // map, so it needs its own callback or an animated cursor draws once.
    cursor.send_frame(output, now, throttle, |data| {
        may_answer_callbacks(data, cycle)
    });
}

/// Answers every frame callback still waiting on what `output` shows, right
/// before the output goes: its layer surfaces get closed and no later frame
/// on it would answer them, so a client blocked on one would wait forever.
pub fn send_last_frame_callbacks(shell: &Shell, output: &Output, now: Duration) {
    send_frames_on_output(shell, output, now, None, |_, _, _| Some(output.clone()));
}

fn send_frames_on_output<F>(
    shell: &Shell,
    output: &Output,
    now: Duration,
    throttle: Option<Duration>,
    primary_for: F,
) where
    F: Fn(&WlSurface, &SurfaceData, bool) -> Option<Output> + Copy,
{
    if let Some(monitor) = shell.monitor(output) {
        let visible = !monitor.is_hidden() && !shell.session_lock.is_active();
        for (index, workspace) in monitor.workspaces().iter().enumerate() {
            let active = visible && index == monitor.active_index();
            for tile in workspace.tiles() {
                let resizing = active
                    && tile.resize_blur().strength() > 0.0
                    && tile.is_shown()
                    && workspace.fullscreen().is_none_or(|id| id == tile.id());
                tile.window()
                    .send_frame(output, now, throttle, |surface, data| {
                        primary_for(surface, data, resizing)
                    });
            }
        }
    }
    let primary_scanout_output =
        |surface: &WlSurface, data: &SurfaceData| primary_for(surface, data, false);
    for layer in layer_map_for_output(output).layers() {
        layer.send_frame(output, now, throttle, primary_scanout_output);
    }
    if let Some(lock) = shell.session_lock.surface_on(output) {
        send_frames_surface_tree(
            lock.wl_surface(),
            output,
            now,
            throttle,
            primary_scanout_output,
        );
    }
}

/// Points each visible surface at the planes when its buffer could have been
/// scanned out but was not, and at the compositing GPU otherwise. Unchanged
/// feedback is not resent.
pub fn send_dmabuf_feedback(
    shell: &Shell,
    output: &Output,
    render: &DmabufFeedback,
    scanout: &DmabufFeedback,
    states: &RenderElementStates,
) {
    let select = |surface: &WlSurface, _: &SurfaceData| {
        select_dmabuf_feedback(surface, states, render, scanout)
    };
    if let Some(monitor) = shell.monitor(output) {
        for tile in shell.visible_windows(monitor) {
            tile.window()
                .send_dmabuf_feedback(output, surface_primary_scanout_output, select);
        }
    }
    for layer in layer_map_for_output(output).layers() {
        layer.send_dmabuf_feedback(output, surface_primary_scanout_output, select);
    }
}

/// Every presentation-feedback callback of what this frame shows, to resolve
/// when it reaches the screen. Zero-copy is flagged per surface.
pub fn take_presentation_feedbacks(
    shell: &Shell,
    output: &Output,
    cursor: &Cursor,
    states: &RenderElementStates,
) -> OutputPresentationFeedback {
    let mut feedback = OutputPresentationFeedback::new(output);
    let flags = |surface: &WlSurface, _: &SurfaceData| {
        surface_presentation_feedback_flags_from_states(surface, None, states)
    };

    if let Some(monitor) = shell.monitor(output) {
        for tile in shell.visible_windows(monitor) {
            tile.window().take_presentation_feedback(
                &mut feedback,
                surface_primary_scanout_output,
                flags,
            );
        }
    }
    for layer in layer_map_for_output(output).layers() {
        layer.take_presentation_feedback(&mut feedback, surface_primary_scanout_output, flags);
    }
    if let Some(lock) = shell.session_lock.surface_on(output) {
        take_presentation_feedback_surface_tree(
            lock.wl_surface(),
            &mut feedback,
            surface_primary_scanout_output,
            flags,
        );
    }
    for surface in cursor.surfaces() {
        take_presentation_feedback_surface_tree(
            surface,
            &mut feedback,
            surface_primary_scanout_output,
            flags,
        );
    }

    feedback
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_surface_is_answered_once_in_a_refresh_cycle() {
        let last = LastAnswered::default();
        let cycle = RefreshCycle::next();
        assert!(cycle.claim(&last.callbacks));
        assert!(!cycle.claim(&last.callbacks));
        assert!(cycle.claim(&last.barrier), "barriers have their own turn");
        assert!(RefreshCycle::next().claim(&last.callbacks));
    }

    #[test]
    fn a_cycle_without_a_vblank_ends_after_a_refresh_interval() {
        let interval = Duration::from_millis(16);
        let began = Duration::from_secs(1);
        let mut current = CurrentCycle::begin(began);
        let cycle = current.at(began, interval);
        assert_eq!(current.at(began + interval / 2, interval), cycle);

        let idle_until = began + interval + interval / 4;
        let next = current.at(idle_until, interval);
        assert_ne!(next, cycle);
        assert_eq!(current.at(idle_until + interval / 2, interval), next);
    }
}
