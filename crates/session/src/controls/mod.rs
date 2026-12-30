//! The keys every laptop has: volume, brightness and media transport.
//!
//! Each control runs a system tool (`wpctl`, `brightnessctl`, `playerctl`) on
//! the async pool and reports the new level through an on-screen display. One
//! worker applies them in order, so a held key queues steps rather than racing
//! a dozen tool invocations against each other, and batches volume steps that
//! queue up behind a slow tool. Display brightness is the compositor's own
//! (see `crownpositor_display::brightness`); only its OSD comes through here.

mod audio;
mod brightness;
mod media;
mod osd;

use std::{fmt, str::FromStr};

use thiserror::Error;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use crate::runtime::TaskSender;

pub use media::MediaCommand;
use osd::Osd;
pub use osd::{Gauge, Level};

/// A signed change, in percent of the full range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step(pub i8);

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.0 < 0 { '-' } else { '+' };
        write!(f, "{}%{sign}", self.0.unsigned_abs())
    }
}

impl FromStr for Step {
    type Err = ParseControlError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.trim_end_matches('%')
            .parse::<i8>()
            .ok()
            .filter(|step| *step != 0 && step.unsigned_abs() <= 100)
            .map(Step)
            .ok_or_else(|| ParseControlError(s.to_owned()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Volume(Step),
    ToggleMute,
    ToggleMicMute,
    Brightness(Step),
    KeyboardBrightness(Step),
    Media(MediaCommand),
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid control `{0}`")]
pub struct ParseControlError(String);

impl Control {
    /// Whether holding the key keeps stepping, the way a held volume key does.
    pub fn repeats(self) -> bool {
        matches!(
            self,
            Self::Volume(_) | Self::Brightness(_) | Self::KeyboardBrightness(_)
        )
    }

    /// Parses the argument of a `volume`, `brightness`, `kbd-brightness` or
    /// `media` action.
    pub fn parse(name: &str, argument: &str) -> Result<Self, ParseControlError> {
        match (name, argument) {
            ("volume", "mute") => Ok(Self::ToggleMute),
            ("volume", step) => step.parse().map(Self::Volume),
            ("mic", "mute") => Ok(Self::ToggleMicMute),
            ("brightness", step) => step.parse().map(Self::Brightness),
            ("kbd-brightness", step) => step.parse().map(Self::KeyboardBrightness),
            ("media", command) => command.parse().map(Self::Media),
            _ => Err(ParseControlError(format!("{name} {argument}"))),
        }
    }

    /// Runs the tool and reads back the level to show, if this control has one.
    fn apply(self) -> Option<osd::Level> {
        match self {
            Self::Volume(step) => audio::step_volume(step),
            Self::ToggleMute => audio::toggle_mute(),
            Self::ToggleMicMute => audio::toggle_mic_mute(),
            Self::Brightness(_) => None,
            Self::KeyboardBrightness(step) => brightness::step_keyboard(step),
            Self::Media(command) => {
                media::send(command);
                None
            }
        }
    }
}

enum Request {
    Apply(Control),
    Show(Level),
    LowerVolume { first: Step, remaining: Step },
}

impl Request {
    /// Keyboard backlights round each step to a hardware level. Volume changes
    /// can merge in one direction, but the first decrease must apply the 100%
    /// limit before further steps if another tool amplified the sink.
    fn absorb(&mut self, next: &Self) -> bool {
        let Self::Apply(Control::Volume(more)) = next else {
            return false;
        };
        match self {
            Self::Apply(Control::Volume(first)) if first.0 < 0 && more.0 < 0 => {
                *self = Self::LowerVolume {
                    first: *first,
                    remaining: *more,
                };
            }
            Self::Apply(Control::Volume(step)) if step.0 > 0 && more.0 > 0 => {
                step.0 = step.0.saturating_add(more.0).min(100);
            }
            Self::LowerVolume { remaining, .. } if more.0 < 0 => {
                remaining.0 = remaining.0.saturating_add(more.0).max(-100);
            }
            _ => return false,
        }
        true
    }
}

/// Read waiting steps just before each tool run. For an uninterrupted volume hold,
/// only the run already in progress and one final batch can finish after
/// release. A mute or a direction change starts a separate batch.
fn merge_steps(
    mut first: Request,
    waiting: impl Iterator<Item = Request>,
) -> (Request, Option<Request>) {
    for next in waiting {
        if !first.absorb(&next) {
            return (first, Some(next));
        }
    }
    (first, None)
}

/// The compositor's handle on the control worker.
pub struct Controls {
    requests: UnboundedSender<Request>,
}

impl Controls {
    pub fn start<State: 'static>(tasks: &TaskSender<State>) -> Self {
        let (requests, queue) = mpsc::unbounded_channel();
        tasks.spawn(work(queue));
        Self { requests }
    }

    pub fn apply(&self, control: Control) {
        self.send(Request::Apply(control));
    }

    /// Shows a level the compositor changed itself, in the same bubble as
    /// the others.
    pub fn show(&self, level: Level) {
        self.send(Request::Show(level));
    }

    fn send(&self, request: Request) {
        if self.requests.send(request).is_err() {
            tracing::warn!("the control worker is gone");
        }
    }
}

async fn work(mut queue: UnboundedReceiver<Request>) {
    let mut osd = Osd::default();
    let mut pending = None;
    loop {
        let first = match pending.take() {
            Some(request) => request,
            None => match queue.recv().await {
                Some(request) => request,
                None => return,
            },
        };
        let count = queue.len();
        let waiting = std::iter::from_fn(|| queue.try_recv().ok()).take(count);
        let (request, next) = merge_steps(first, waiting);
        pending = next;
        let level = match request {
            Request::Apply(control) => tokio::task::spawn_blocking(move || control.apply())
                .await
                .ok()
                .flatten(),
            Request::LowerVolume { first, remaining } => tokio::task::spawn_blocking(move || {
                audio::step_volume(first)?;
                audio::step_volume(remaining)
            })
            .await
            .ok()
            .flatten(),
            Request::Show(level) => Some(level),
        };
        if let Some(level) = level {
            osd.show(level).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merged(controls: &[Control]) -> Vec<Control> {
        let mut requests = controls.iter().copied().map(Request::Apply);
        let mut pending = requests.next();
        let mut result = Vec::new();
        while let Some(first) = pending {
            let (batch, next) = merge_steps(first, &mut requests);
            match batch {
                Request::Apply(control) => result.push(control),
                Request::LowerVolume { first, remaining } => {
                    result.extend([Control::Volume(first), Control::Volume(remaining)]);
                }
                Request::Show(_) => unreachable!(),
            }
            pending = next;
        }
        result
    }

    #[test]
    fn a_hold_queued_behind_a_mute_needs_one_final_run() {
        let up = Control::Volume(Step(5));
        let (_, pending) = merge_steps(
            Request::Apply(Control::ToggleMute),
            [Request::Apply(up)].into_iter(),
        );
        let Some(first) = pending else {
            panic!("the mute consumed a volume step");
        };
        let repeats = [up; 12].into_iter().map(Request::Apply);
        let (last, next) = merge_steps(first, repeats);
        assert!(matches!(last, Request::Apply(Control::Volume(Step(65)))));
        assert!(next.is_none());
    }

    #[test]
    fn steps_read_with_or_without_a_percent_sign() {
        assert_eq!("+5".parse(), Ok(Step(5)));
        assert_eq!("-10%".parse(), Ok(Step(-10)));
        assert!("0".parse::<Step>().is_err());
        assert!("+101".parse::<Step>().is_err());
        assert!("loud".parse::<Step>().is_err());
    }

    #[test]
    fn steps_print_the_way_the_tools_take_them() {
        assert_eq!(Step(5).to_string(), "5%+");
        assert_eq!(Step(-5).to_string(), "5%-");
    }

    #[test]
    fn controls_parse_from_their_action_arguments() {
        assert_eq!(Control::parse("volume", "+5"), Ok(Control::Volume(Step(5))));
        assert_eq!(Control::parse("volume", "mute"), Ok(Control::ToggleMute));
        assert_eq!(Control::parse("mic", "mute"), Ok(Control::ToggleMicMute));
        assert_eq!(
            Control::parse("kbd-brightness", "-33"),
            Ok(Control::KeyboardBrightness(Step(-33)))
        );
        assert_eq!(
            Control::parse("media", "play-pause"),
            Ok(Control::Media(MediaCommand::PlayPause))
        );
        assert!(Control::parse("mic", "+5").is_err());
    }

    #[test]
    fn waiting_volume_increases_become_one() {
        let up = Control::Volume(Step(5));
        assert_eq!(merged(&[up]), [up]);
        assert_eq!(merged(&[up, up, up]), [Control::Volume(Step(15))]);
    }

    #[test]
    fn keyboard_steps_keep_their_individual_rounding() {
        for step in [34, -34] {
            let key = Control::KeyboardBrightness(Step(step));
            assert_eq!(merged(&[key, key]), [key, key]);
        }
    }

    #[test]
    fn a_mute_between_two_steps_keeps_its_place() {
        let up = Control::Volume(Step(5));
        assert_eq!(
            merged(&[up, up, Control::ToggleMute, Control::ToggleMute, up]),
            [
                Control::Volume(Step(10)),
                Control::ToggleMute,
                Control::ToggleMute,
                up
            ]
        );
    }

    #[test]
    fn a_step_up_and_a_step_down_do_not_cancel_out() {
        let (up, down) = (Control::Volume(Step(5)), Control::Volume(Step(-5)));
        assert_eq!(merged(&[up, down, down]), [up, down, down]);
    }

    #[test]
    fn the_first_decrease_limits_an_amplified_sink() {
        let down = Control::Volume(Step(-5));
        assert_eq!(
            merged(&[down, down, down]),
            [down, Control::Volume(Step(-10))]
        );
    }

    #[test]
    fn a_merged_step_stays_within_the_full_range() {
        let volume = |step| Control::Volume(Step(step));
        assert_eq!(merged(&[volume(60); 4]), [volume(100)]);
        assert_eq!(merged(&[volume(-60); 4]), [volume(-60), volume(-100)]);
    }

    #[test]
    fn only_stepping_controls_repeat() {
        assert!(Control::Volume(Step(5)).repeats());
        assert!(!Control::ToggleMute.repeats());
        assert!(!Control::Media(MediaCommand::Next).repeats());
    }
}
