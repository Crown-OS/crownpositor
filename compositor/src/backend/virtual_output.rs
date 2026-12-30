//! Outputs with no display: `crownos_virtual_output_v1`.
//!
//! A virtual output enters the shell through the same door as a monitor —
//! [`Shell::add_output`] — so it gets workspaces, a layer map, a `wl_output`
//! global and an output-management head like any other. What it does not get
//! is a scanout loop: nothing draws it except the capture sessions pointed at
//! it, and its frame clock ticks only when its client calls `request_frame`.
//!
//! [`Shell::add_output`]: crate::shell::Shell::add_output

use std::time::Duration;

use smithay::{
    desktop::{layer_map_for_output, utils::OutputPresentationFeedback},
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback,
    utils::Transform,
    wayland::presentation::Refresh,
};

use protocols::crownos_virtual_output::{CloseReason, VirtualMode, VirtualOutput, full_name};

use crate::{
    backend::{
        headless::FrameClock,
        present::{self, RefreshCycle, ReleasedClients},
    },
    shell::{
        monitor::{OutputDescriptor, Presence},
        output_kind::OutputKind,
    },
    state::State,
};

/// Who paces a virtual output and decides when it goes away.
pub(super) enum Owner {
    Client(VirtualOutput),
    /// `HEADLESS-1`, the shared agent workspace.
    Compositor,
    /// One agent's own workspace.
    Agent,
}

struct VirtualHead {
    owner: Owner,
    output: Output,
    /// The frame clock of a compositor-owned output.
    clock: Option<FrameClock>,
    frame_requested: bool,
    /// What the owner was last told the window in front is called.
    front_title: Option<String>,
}

#[derive(Default)]
pub struct VirtualOutputs {
    heads: Vec<VirtualHead>,
}

impl VirtualOutputs {
    pub fn contains(&self, output: &Output) -> bool {
        self.heads.iter().any(|head| head.output == *output)
    }

    fn position(&self, protocol: &VirtualOutput) -> Option<usize> {
        self.heads.iter().position(
            |head| matches!(&head.owner, Owner::Client(owner) if owner.id() == protocol.id()),
        )
    }

    pub fn compositor_owned(&self) -> Option<&Output> {
        self.heads
            .iter()
            .find(|head| matches!(head.owner, Owner::Compositor))
            .map(|head| &head.output)
    }

    /// Whether the compositor ticks `output` itself.
    pub(super) fn has_clock(&self, output: &Output) -> bool {
        self.heads
            .iter()
            .any(|head| head.output == *output && !matches!(head.owner, Owner::Client(_)))
    }

    pub(super) fn set_clock(&mut self, output: &Output, clock: FrameClock) {
        if let Some(head) = self.heads.iter_mut().find(|head| head.output == *output) {
            head.clock = Some(clock);
        }
    }

    /// The frame clocks of `output`, or of every compositor-owned output.
    pub(super) fn clocks_mut(
        &mut self,
        output: Option<&Output>,
    ) -> impl Iterator<Item = &mut FrameClock> {
        self.heads
            .iter_mut()
            .filter(move |head| output.is_none_or(|output| head.output == *output))
            .filter_map(|head| head.clock.as_mut())
    }

    pub(super) fn request_frame(&mut self, output: &Output) {
        if let Some(head) = self.heads.iter_mut().find(|head| head.output == *output) {
            head.frame_requested = true;
        }
    }
}

fn smithay_mode(mode: VirtualMode) -> Mode {
    Mode {
        size: mode.size,
        refresh: mode.refresh(),
    }
}

pub(super) fn refresh_interval(mode: VirtualMode) -> Duration {
    Duration::from_nanos(1_000_000_000_000 / u64::from(mode.refresh_mhz.max(1)))
}

impl State {
    pub fn create_virtual_output(
        &mut self,
        protocol: VirtualOutput,
        name: &str,
        mode: VirtualMode,
    ) {
        let name = full_name(name);
        let owner = Owner::Client(protocol.clone());
        if self
            .add_virtual_head(owner, &name, mode, Presence::Shown)
            .is_none()
        {
            protocol.closed(CloseReason::NameTaken);
            return;
        }
        protocol.created(&name);
    }

    /// `None` when an output already goes by `name`.
    pub(super) fn add_virtual_head(
        &mut self,
        owner: Owner,
        name: &str,
        mode: VirtualMode,
        presence: Presence,
    ) -> Option<Output> {
        if self.shell.monitor_by_name(name).is_some() {
            return None;
        }

        let current = smithay_mode(mode);
        let output = self.shell.add_output(
            &self.common.display_handle,
            &self.config.current,
            OutputDescriptor {
                name: name.to_owned(),
                physical: PhysicalProperties {
                    size: (0, 0).into(),
                    subpixel: Subpixel::Unknown,
                    make: "CrownOS".into(),
                    model: "Virtual Output".into(),
                    serial_number: name.to_owned(),
                },
                modes: vec![current],
                preferred: Some(current),
                current,
                native_transform: Transform::Normal,
                serial: None,
                edid: None,
                presence,
                kind: OutputKind::Virtual,
            },
        );
        self.apply_virtual_scale(&output, mode);

        self.virtual_outputs.heads.push(VirtualHead {
            owner,
            output: output.clone(),
            clock: None,
            frame_requested: true,
            front_title: None,
        });
        self.output_added(&output);
        tracing::info!(output = name, ?mode, "virtual output created");
        Some(output)
    }

    pub fn set_virtual_output_mode(&mut self, protocol: &VirtualOutput, mode: VirtualMode) {
        let Some(output) = self
            .virtual_outputs
            .position(protocol)
            .map(|index| self.virtual_outputs.heads[index].output.clone())
        else {
            return;
        };
        let current = smithay_mode(mode);
        if let Some(previous) = output
            .current_mode()
            .filter(|previous| *previous != current)
        {
            output.delete_mode(previous);
        }
        output.add_mode(current);
        output.set_preferred(current);
        if let Some(monitor) = self.shell.monitor_mut(&output) {
            let config = monitor.config_mut();
            config.modes = vec![current];
            config.preferred_mode = Some(current);
            monitor.set_mode(current);
        }
        self.apply_virtual_scale(&output, mode);
        self.capture.mark_output_damaged(&output);
        self.refresh_output_heads();
    }

    pub fn request_virtual_output_frame(&mut self, protocol: &VirtualOutput) {
        if let Some(index) = self.virtual_outputs.position(protocol) {
            self.virtual_outputs.heads[index].frame_requested = true;
        }
    }

    pub fn remove_virtual_output(&mut self, protocol: &VirtualOutput) {
        if let Some(index) = self.virtual_outputs.position(protocol) {
            self.remove_virtual_head(index);
        }
    }

    /// Removes a virtual output that the compositor owns.
    pub(crate) fn remove_compositor_output(&mut self, output: &Output) {
        if let Some(index) = self.virtual_outputs.heads.iter().position(|head| {
            head.output == *output && matches!(head.owner, Owner::Compositor | Owner::Agent)
        }) {
            self.remove_virtual_head(index);
        }
    }

    fn remove_virtual_head(&mut self, index: usize) {
        self.persist_pending_output_config();
        let head = self.virtual_outputs.heads.swap_remove(index);
        self.output_removed(&head.output);
        tracing::info!(output = head.output.name(), "virtual output removed");
    }

    fn apply_virtual_scale(&mut self, output: &Output, mode: VirtualMode) {
        if let Some(monitor) = self.shell.monitor_mut(output) {
            monitor.set_scale(mode.scale());
        }
        self.shell.arrange_outputs();
        self.shell.refresh_usable(output);
        self.shell.readvertise_output(output);
    }
}

/// Advances every virtual output a frame was asked for: lets through the
/// timed commits due by now, steps the animations and marks its capture
/// sessions, which render next. Returns the outputs whose surfaces are owed
/// frame callbacks once they have.
impl State {
    /// Tells each client-owned virtual output what the window in front on it is called, when
    /// that changed. A string comparison per virtual output when nothing did.
    pub fn refresh_virtual_output_titles(&mut self) {
        for head in &mut self.virtual_outputs.heads {
            let Owner::Client(protocol) = &head.owner else {
                continue;
            };
            let title = self
                .shell
                .monitor(&head.output)
                .map(|monitor| monitor.active())
                .and_then(|workspace| {
                    workspace
                        .focus()
                        .and_then(|id| workspace.tile(id))
                        .or_else(|| workspace.tiles().last())
                })
                .map_or("", |tile| tile.title());
            if head.front_title.as_deref() != Some(title) {
                protocol.titled(title);
                head.front_title = Some(title.to_owned());
            }
        }
    }
}

pub fn begin_frames(state: &mut State) -> Vec<Output> {
    let outputs: Vec<Output> = state
        .virtual_outputs
        .heads
        .iter_mut()
        .filter_map(|head| std::mem::take(&mut head.frame_requested).then(|| head.output.clone()))
        .collect();
    if outputs.is_empty() {
        return outputs;
    }

    let now: Duration = state.wayland.clock.now().into();
    let mut released = ReleasedClients::default();
    for output in &outputs {
        let timed_commit_waits = present::signal_commit_timers(
            &state.common,
            &state.shell,
            output,
            &state.input.cursor,
            now,
            &mut released,
        );
        if timed_commit_waits {
            state.wake_compositor_outputs(Some(output));
        }
    }
    state.clear_blockers(released);

    for output in &outputs {
        let animated = state.shell.is_animating_on(output);
        state.shell.advance_output_animations(output, now, None);
        if animated {
            state.wake_compositor_outputs(Some(output));
            state.queue_redraw_for_agent_output(output);
        }
        state.capture.mark_output_damaged(output);
    }
    outputs
}

/// Frame callbacks and presentation feedback for the surfaces on `outputs`,
/// after their frame has been captured.
pub fn end_frames(state: &mut State, outputs: &[Output]) {
    let now = state.common.start_time.elapsed();
    let presented: Duration = state.wayland.clock.now().into();
    let throttle = Some(Duration::ZERO);

    for output in outputs {
        let Some(monitor) = state.shell.monitor(output) else {
            continue;
        };
        let refresh = output
            .current_mode()
            .filter(|mode| mode.refresh > 0)
            .map(|mode| {
                Refresh::Fixed(Duration::from_nanos(
                    1_000_000_000_000 / mode.refresh as u64,
                ))
            })
            .unwrap_or(Refresh::Unknown);
        let mut feedback = OutputPresentationFeedback::new(output);
        let flags = |_: &_, _: &_| wp_presentation_feedback::Kind::empty();

        for tile in state.shell.visible_windows(monitor) {
            let window = tile.window();
            window.take_presentation_feedback(&mut feedback, |_, _| Some(output.clone()), flags);
            window.send_frame(output, now, throttle, |_, _| Some(output.clone()));
        }
        let map = layer_map_for_output(output);
        for layer in map.layers() {
            layer.take_presentation_feedback(&mut feedback, |_, _| Some(output.clone()), flags);
            layer.send_frame(output, now, throttle, |_, _| Some(output.clone()));
        }
        state
            .input
            .cursor
            .send_frame(output, now, throttle, |_| true);

        feedback.presented::<_, smithay::utils::Monotonic>(
            presented,
            refresh,
            0,
            wp_presentation_feedback::Kind::empty(),
        );
    }

    // Nothing tracks which output a virtual one's surfaces are shown on, so
    // their FIFO barriers are released as "shown nowhere else".
    let mut released = ReleasedClients::default();
    for output in outputs {
        present::signal_fifo_barriers(
            &state.shell,
            output,
            &state.input.cursor,
            RefreshCycle::next(),
            &mut released,
        );
    }
    state.clear_blockers(released);
}
