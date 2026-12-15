//! What a monitor shows while the user watches an agent workspace, and the
//! Takeover animation that hands it to them.
//!
//! The agent's output does not move. The monitor draws the agent output's
//! workspace in place of its own, with the edge glow, a dark backdrop and the
//! Takeover button over it, and hides its bar and dock. The timings and curves
//! are the ones of the CrownOS UI kit (`content/ui/agent-workspace.html`).

use motion::CubicBezier;
use protocols::crownos_agent_workspace::WorkspaceState;

use crate::utils::id::{OutputId, WorkspaceId};

/// What Space Control and the renderer know of one agent workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentTile {
    pub number: u32,
    /// The agent's hidden output; `None` while the user has taken it over.
    pub output: Option<OutputId>,
    /// The user's workspace that holds the windows while the user has taken it over.
    pub paused: Option<(OutputId, WorkspaceId)>,
    pub agent: String,
    pub task: String,
    pub color: u32,
    pub state: WorkspaceState,
}

const OPEN_SECONDS: f32 = 0.3;
pub const WAVE_SECONDS: f32 = 1.05;
const STANDARD: CubicBezier = CubicBezier::new(0.4, 0.0, 0.2, 1.0);
const BAR_EASE: CubicBezier = CubicBezier::new(0.2, 0.9, 0.25, 1.0);
const DOCK_EASE: CubicBezier = CubicBezier::new(0.34, 1.32, 0.64, 1.0);

const GLOW_FADE_SECONDS: f32 = 0.6;
const BUTTON_FADE_SECONDS: f32 = 0.32;
const CURSOR_FADE_SECONDS: f32 = 0.25;
const BAR_DELAY_SECONDS: f32 = 0.18;
const BAR_SLIDE_SECONDS: f32 = 0.42;
const BAR_FADE_SECONDS: f32 = 0.25;
const DOCK_DELAY_SECONDS: f32 = 0.26;
const DOCK_SLIDE_SECONDS: f32 = 0.5;
const DOCK_FADE_SECONDS: f32 = 0.2;
const TAKEOVER_SECONDS: f32 = DOCK_DELAY_SECONDS + DOCK_SLIDE_SECONDS;

/// How far the bar and the dock are out of view while the user watches.
pub const BAR_HIDDEN_OFFSET: f64 = -52.0;
pub const DOCK_HIDDEN_OFFSET: f64 = 130.0;
pub const BACKDROP_ALPHA: f32 = 0.3;
pub const BUTTON_SCALE: f64 = 1.2;
const BUTTON_TAKEN_SCALE: f64 = 1.12;
const GLOW_TAKEN_SCALE: f64 = 1.04;
/// One turn of the glow's gradient.
pub const GLOW_TURN_SECONDS: f32 = 14.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewPhase {
    /// The agent workspace is on screen and the overlay fades in.
    Watching,
    /// The user took over: the monitor shows its own workspace again and the
    /// overlay eases away while the bar and the dock come back.
    TakingOver,
}

/// The overlay strengths when the user took over, which the Takeover animation fades from.
#[derive(Debug, Clone, Copy, PartialEq)]
struct OverlayAtTakeover {
    glow_alpha: f32,
    backdrop_alpha: f32,
    button_alpha: f32,
}

#[derive(Debug, Clone)]
pub struct AgentView {
    /// The agent output on screen; `None` once taken over.
    agent_output: Option<OutputId>,
    color: u32,
    finished: bool,
    phase: ViewPhase,
    elapsed: f32,
    at_takeover: OverlayAtTakeover,
    pub button_hovered: bool,
    pub button_pressed: bool,
}

/// What the renderer draws of an agent view in one frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewFrame {
    pub color: u32,
    pub glow_alpha: f32,
    pub glow_scale: f64,
    pub glow_turns: f32,
    pub backdrop_alpha: f32,
    pub button_alpha: f32,
    pub button_scale: f64,
    pub agent_cursor_alpha: f32,
    pub bar_offset: f64,
    pub bar_alpha: f32,
    pub dock_offset: f64,
    pub dock_alpha: f32,
}

impl AgentView {
    pub fn watching(agent_output: OutputId, color: u32, finished: bool) -> Self {
        Self {
            agent_output: Some(agent_output),
            color,
            finished,
            phase: ViewPhase::Watching,
            elapsed: 0.0,
            at_takeover: OverlayAtTakeover {
                glow_alpha: 1.0,
                backdrop_alpha: BACKDROP_ALPHA,
                button_alpha: 1.0,
            },
            button_hovered: false,
            button_pressed: false,
        }
    }

    pub fn agent_output(&self) -> Option<OutputId> {
        self.agent_output
    }

    pub fn phase(&self) -> ViewPhase {
        self.phase
    }

    pub fn set_finished(&mut self, finished: bool) {
        self.finished = finished;
    }

    pub fn set_color(&mut self, color: u32) {
        self.color = color;
    }

    /// Starts the Takeover animation from the overlay as it is now, so that nothing gets
    /// brighter while it fades.
    pub fn take_over(&mut self) {
        if self.phase == ViewPhase::Watching {
            let frame = self.watching_frame();
            self.at_takeover = OverlayAtTakeover {
                glow_alpha: frame.glow_alpha,
                backdrop_alpha: frame.backdrop_alpha,
                button_alpha: frame.button_alpha,
            };
        }
        self.agent_output = None;
        self.phase = ViewPhase::TakingOver;
        self.elapsed = 0.0;
        self.button_hovered = false;
        self.button_pressed = false;
    }

    pub fn step(&mut self, dt: f32) {
        self.elapsed += dt;
    }

    /// The Takeover animation ended, so the view can go.
    pub fn is_done(&self) -> bool {
        self.phase == ViewPhase::TakingOver && self.elapsed >= TAKEOVER_SECONDS
    }

    /// The glow keeps turning while the agent works, so a working view always animates.
    pub fn is_animating(&self) -> bool {
        match self.phase {
            ViewPhase::Watching => !self.finished || self.wave_progress().is_some(),
            ViewPhase::TakingOver => !self.is_done(),
        }
    }

    /// Each transition sends one pulse from the Takeover button.
    pub fn wave_progress(&self) -> Option<f32> {
        let duration = match self.phase {
            ViewPhase::Watching => WAVE_SECONDS,
            ViewPhase::TakingOver => TAKEOVER_SECONDS,
        };
        (self.elapsed < duration).then_some(self.elapsed / duration)
    }

    pub fn frame(&self) -> ViewFrame {
        match self.phase {
            ViewPhase::Watching => self.watching_frame(),
            ViewPhase::TakingOver => self.taking_over_frame(),
        }
    }

    fn watching_frame(&self) -> ViewFrame {
        let shown = STANDARD.ease((self.elapsed / OPEN_SECONDS).clamp(0.0, 1.0));
        let idle = if self.finished { FINISHED_GLOW } else { 1.0 };
        ViewFrame {
            color: self.color,
            glow_alpha: shown * idle,
            glow_scale: 1.0,
            glow_turns: if self.finished {
                0.0
            } else {
                self.elapsed / GLOW_TURN_SECONDS
            },
            backdrop_alpha: shown * BACKDROP_ALPHA,
            button_alpha: shown,
            button_scale: BUTTON_SCALE,
            agent_cursor_alpha: 1.0,
            bar_offset: BAR_HIDDEN_OFFSET,
            bar_alpha: 0.0,
            dock_offset: DOCK_HIDDEN_OFFSET,
            dock_alpha: 0.0,
        }
    }

    fn taking_over_frame(&self) -> ViewFrame {
        let time = self.elapsed;
        let glow = 1.0 - progress(time, 0.0, GLOW_FADE_SECONDS, STANDARD);
        let button = progress(time, 0.0, BUTTON_FADE_SECONDS, STANDARD);
        let bar = progress(time, BAR_DELAY_SECONDS, BAR_SLIDE_SECONDS, BAR_EASE);
        let dock = progress(time, DOCK_DELAY_SECONDS, DOCK_SLIDE_SECONDS, DOCK_EASE);
        ViewFrame {
            color: self.color,
            glow_alpha: glow * self.at_takeover.glow_alpha,
            glow_scale: 1.0 + (GLOW_TAKEN_SCALE - 1.0) * f64::from(1.0 - glow),
            glow_turns: 0.0,
            backdrop_alpha: glow * self.at_takeover.backdrop_alpha,
            button_alpha: (1.0 - button) * self.at_takeover.button_alpha,
            button_scale: BUTTON_SCALE * (1.0 + (BUTTON_TAKEN_SCALE - 1.0) * f64::from(button)),
            agent_cursor_alpha: 1.0 - progress(time, 0.0, CURSOR_FADE_SECONDS, CubicBezier::LINEAR),
            bar_offset: BAR_HIDDEN_OFFSET * f64::from(1.0 - bar),
            bar_alpha: progress(time, BAR_DELAY_SECONDS, BAR_FADE_SECONDS, CubicBezier::EASE),
            dock_offset: DOCK_HIDDEN_OFFSET * f64::from(1.0 - dock),
            dock_alpha: progress(
                time,
                DOCK_DELAY_SECONDS,
                DOCK_FADE_SECONDS,
                CubicBezier::EASE,
            ),
        }
    }
}

/// A finished agent's glow stands still at this strength.
const FINISHED_GLOW: f32 = 0.6;

fn progress(time: f32, delay: f32, duration: f32, easing: CubicBezier) -> f32 {
    easing.ease(((time - delay) / duration).clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> AgentView {
        AgentView::watching(OutputId::from_raw(7), 0x2483ff, false)
    }

    #[test]
    fn watching_hides_the_panels() {
        let mut view = view();
        view.step(1.0);
        let frame = view.frame();
        assert_eq!(frame.bar_alpha, 0.0);
        assert_eq!(frame.dock_alpha, 0.0);
        assert!((frame.backdrop_alpha - BACKDROP_ALPHA).abs() < 1e-6);
        assert!((frame.glow_alpha - 1.0).abs() < 1e-6);
    }

    #[test]
    fn takeover_brings_the_panels_back() {
        let mut view = view();
        view.take_over();
        assert_eq!(view.agent_output(), None);
        assert!(view.is_animating());
        view.step(TAKEOVER_SECONDS);
        let frame = view.frame();
        assert!(view.is_done());
        assert!(frame.glow_alpha.abs() < 1e-6);
        assert!(frame.bar_offset.abs() < 1e-6);
        assert!(frame.dock_offset.abs() < 1e-3);
        assert!((frame.bar_alpha - 1.0).abs() < 1e-6);
    }

    #[test]
    fn takeover_of_a_finished_view_fades_from_its_still_glow() {
        let mut view = AgentView::watching(OutputId::from_raw(7), 0x2483ff, true);
        view.step(5.0);
        let watched = view.frame();
        view.take_over();
        let first = view.frame();
        assert!(first.glow_alpha <= watched.glow_alpha + 1e-6);
        assert!((first.glow_alpha - FINISHED_GLOW).abs() < 1e-6);
    }

    #[test]
    fn an_early_takeover_fades_from_the_half_open_overlay() {
        let mut view = view();
        view.step(OPEN_SECONDS / 4.0);
        let watched = view.frame();
        view.take_over();
        let first = view.frame();
        assert!(first.backdrop_alpha <= watched.backdrop_alpha + 1e-6);
        assert!(first.button_alpha <= watched.button_alpha + 1e-6);
        assert!(first.glow_alpha <= watched.glow_alpha + 1e-6);
    }

    #[test]
    fn takeover_of_an_open_working_view_fades_from_full_strength() {
        let mut view = view();
        view.step(1.0);
        view.take_over();
        let first = view.frame();
        assert!((first.glow_alpha - 1.0).abs() < 1e-6);
        assert!((first.backdrop_alpha - BACKDROP_ALPHA).abs() < 1e-6);
        assert!((first.button_alpha - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_finished_workspace_animates_through_the_wave_and_then_sleeps() {
        let mut view = AgentView::watching(OutputId::from_raw(7), 0x2483ff, true);
        view.step(OPEN_SECONDS);
        assert!(view.is_animating());
        assert!(view.wave_progress().unwrap() > 0.0);
        view.step(WAVE_SECONDS);
        assert!(!view.is_animating());
        assert_eq!(view.wave_progress(), None);
        view.take_over();
        assert_eq!(view.wave_progress(), Some(0.0));
        view.step(TAKEOVER_SECONDS);
        assert!(view.is_done());
        assert_eq!(view.wave_progress(), None);
    }

    #[test]
    fn a_finished_agent_glows_still() {
        let mut view = AgentView::watching(OutputId::from_raw(7), 0x2483ff, true);
        view.step(5.0);
        assert!(!view.is_animating());
        assert_eq!(view.frame().glow_turns, 0.0);
    }
}

const CONTROL_GLOW_IN_SECONDS: f32 = 0.3;
const CONTROL_GLOW_HOLD_SECONDS: f32 = 2.0;
const CONTROL_GLOW_OUT_SECONDS: f32 = 0.6;

/// The glow on one of the user's own monitors while an agent acts on a window there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ControlGlow {
    pub color: u32,
    elapsed: f32,
    since_action: f32,
}

impl ControlGlow {
    pub fn new(color: u32) -> Self {
        Self {
            color,
            elapsed: 0.0,
            since_action: 0.0,
        }
    }

    /// Another action, maybe by another agent: the glow stays and takes its colour.
    pub fn acted(&mut self, color: u32) {
        self.color = color;
        self.since_action = 0.0;
    }

    pub fn step(&mut self, dt: f32) {
        self.elapsed += dt;
        self.since_action += dt;
    }

    pub fn is_done(&self) -> bool {
        self.since_action >= CONTROL_GLOW_HOLD_SECONDS + CONTROL_GLOW_OUT_SECONDS
    }

    pub fn alpha(&self) -> f32 {
        let fade_in = STANDARD.ease((self.elapsed / CONTROL_GLOW_IN_SECONDS).clamp(0.0, 1.0));
        let fade_out = STANDARD.ease(
            ((self.since_action - CONTROL_GLOW_HOLD_SECONDS) / CONTROL_GLOW_OUT_SECONDS)
                .clamp(0.0, 1.0),
        );
        fade_in * (1.0 - fade_out)
    }

    pub fn turns(&self) -> f32 {
        self.elapsed / GLOW_TURN_SECONDS
    }
}
