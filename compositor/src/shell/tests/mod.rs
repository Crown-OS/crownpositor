//! Output hotplug on a real `Shell`, without a backend.
//!
//! A `Tile` needs a live client surface, so most of these tests carry no
//! windows: they check what the shell does with outputs and their empty
//! workspaces. `windows` brings a client for the ones that do.
//! `plug` and `unplug` end the way the State doors do, by giving the keyboard
//! back.

mod agent_workspaces;
mod chosen_placement;
mod clients;
mod cross_monitor;
mod fuzz;
mod keyboard_handover;
mod output_info;
mod overview_scope;
mod windows;
mod workspace_scope;

use std::time::Duration;

use anyhow::Context;
use smithay::{
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::wayland_server::Display,
    utils::{Logical, Point, Transform},
};

use config::Config;

use crate::{
    layout::{Gaps, WorkspaceMode},
    shell::{
        Location, Shell,
        identity::OfflineHead,
        monitor::{Monitor, OutputDescriptor, Presence},
        output_kind::{NestedPersistence, OutputKind},
        stash::STASH,
        workspace::Workspace,
    },
    state::{State, output_layouts::output_set},
    utils::id::{OutputId, WorkspaceId},
};

struct Fixture {
    display: Display<State>,
    config: Config,
    shell: Shell,
}

struct Head<'a> {
    name: &'a str,
    size: (i32, i32),
    kind: OutputKind,
    serial: Option<&'a str>,
    presence: Presence,
}

impl<'a> Head<'a> {
    fn physical(name: &'a str, size: (i32, i32)) -> Self {
        Self {
            name,
            size,
            kind: OutputKind::Physical,
            serial: None,
            presence: Presence::Shown,
        }
    }

    fn hidden(self) -> Self {
        Self {
            presence: Presence::Hidden,
            ..self
        }
    }

    fn of_kind(self, kind: OutputKind) -> Self {
        Self { kind, ..self }
    }

    fn with_serial(self, serial: &'a str) -> Self {
        Self {
            serial: Some(serial),
            ..self
        }
    }
}

impl Fixture {
    fn new() -> anyhow::Result<Self> {
        Self::with_config(Config::default())
    }

    fn with_config(config: Config) -> anyhow::Result<Self> {
        let display = Display::<State>::new()?;
        let shell = Shell::try_new(&display.handle(), &config)?;
        Ok(Self {
            display,
            config,
            shell,
        })
    }

    fn plug(&mut self, name: &str, size: (i32, i32)) -> Output {
        self.plug_head(Head::physical(name, size))
    }

    fn plug_head(&mut self, head: Head) -> Output {
        let mode = Mode {
            size: head.size.into(),
            refresh: 60_000,
        };
        let output = self.shell.add_output(
            &self.display.handle(),
            &self.config,
            OutputDescriptor {
                name: head.name.to_owned(),
                physical: PhysicalProperties {
                    size: (0, 0).into(),
                    subpixel: Subpixel::Unknown,
                    make: "Test".into(),
                    model: "Monitor".into(),
                    serial_number: head.name.to_owned(),
                },
                modes: vec![mode],
                preferred: Some(mode),
                current: mode,
                native_transform: Transform::Normal,
                serial: head.serial.map(str::to_owned),
                edid: None,
                presence: head.presence,
                kind: head.kind,
            },
        );
        self.shell.apply_output_settings(&self.config, None);
        self.shell.hand_keyboard_back();
        output
    }

    fn unplug(&mut self, output: &Output) {
        self.shell.remove_output(&self.display.handle(), output);
        self.shell.hand_keyboard_back();
    }

    fn monitor(&self, output: &Output) -> anyhow::Result<&Monitor> {
        self.shell
            .monitor(output)
            .with_context(|| format!("{} is not in the shell", output.name()))
    }

    fn origin(&self, output: &Output) -> anyhow::Result<Point<i32, Logical>> {
        Ok(self.monitor(output)?.geometry().loc)
    }

    fn workspace_ids(&self, output: &Output) -> anyhow::Result<Vec<WorkspaceId>> {
        Ok(self
            .monitor(output)?
            .workspaces()
            .iter()
            .map(|workspace| workspace.id())
            .collect())
    }
}

#[test]
fn two_outputs_are_arranged_side_by_side() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let left = fixture.plug("DP-1", (1920, 1080));
    let right = fixture.plug("DP-2", (1280, 720));

    assert_eq!(fixture.origin(&left)?, (0, 0).into());
    assert_eq!(fixture.origin(&right)?, (1920, 0).into());
    Ok(())
}

#[test]
fn removing_the_left_output_moves_the_right_one_to_the_origin() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let left = fixture.plug("DP-1", (1920, 1080));
    let right = fixture.plug("DP-2", (1280, 720));

    fixture.unplug(&left);

    assert!(fixture.shell.monitor(&left).is_none());
    assert_eq!(fixture.origin(&right)?, (0, 0).into());
    Ok(())
}

#[test]
fn the_survivor_keeps_its_workspaces() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let left = fixture.plug("DP-1", (1920, 1080));
    let right = fixture.plug("DP-2", (1280, 720));
    let before = fixture.workspace_ids(&right)?;

    fixture.unplug(&left);

    assert_eq!(fixture.workspace_ids(&right)?, before);
    Ok(())
}

#[test]
fn an_empty_workspace_is_not_carried_back_on_replug() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let left = fixture.plug("DP-1", (1920, 1080));
    let right = fixture.plug("DP-2", (1280, 720));
    let left_before = fixture.workspace_ids(&left)?;
    let right_before = fixture.workspace_ids(&right)?;

    fixture.unplug(&left);
    let left_again = fixture.plug("DP-1", (1920, 1080));

    let left_after = fixture.workspace_ids(&left_again)?;
    assert_eq!(fixture.workspace_ids(&right)?, right_before);
    assert_eq!(left_after.len(), 1);
    assert!(left_after.iter().all(|id| !left_before.contains(id)));
    Ok(())
}

fn identity_of(fixture: &Fixture, output: &Output) -> anyhow::Result<String> {
    Ok(fixture
        .monitor(output)?
        .config()
        .connector
        .as_str()
        .to_owned())
}

#[test]
fn twin_monitors_go_by_their_connectors_until_one_leaves() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let first = fixture.plug_head(Head::physical("DP-1", (1920, 1080)).with_serial("A1"));
    assert_eq!(identity_of(&fixture, &first)?, "Test Monitor A1");

    let twin = fixture.plug_head(Head::physical("DP-2", (1920, 1080)).with_serial("A1"));
    assert_eq!(identity_of(&fixture, &first)?, "DP-1");
    assert_eq!(identity_of(&fixture, &twin)?, "DP-2");

    fixture.unplug(&first);
    assert_eq!(identity_of(&fixture, &twin)?, "Test Monitor A1");
    Ok(())
}

#[test]
fn a_switched_off_twin_still_makes_both_go_by_their_connectors() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let lit = fixture.plug_head(Head::physical("DP-1", (1920, 1080)).with_serial("A1"));
    fixture.shell.set_offline_heads(vec![OfflineHead::new(
        "DP-2",
        "Test Monitor A1",
        OutputKind::Physical,
    )]);
    assert_eq!(identity_of(&fixture, &lit)?, "DP-1");
    assert_eq!(fixture.shell.offline_heads()[0].identity, "DP-2");

    let switched_on = fixture.plug_head(Head::physical("DP-2", (1920, 1080)).with_serial("A1"));
    assert_eq!(identity_of(&fixture, &switched_on)?, "DP-2");
    assert!(fixture.shell.offline_heads().is_empty());

    fixture.shell.set_offline_heads(Vec::new());
    fixture.unplug(&switched_on);
    assert_eq!(identity_of(&fixture, &lit)?, "Test Monitor A1");
    Ok(())
}

#[test]
fn only_physical_monitors_are_persisted_unless_nested_is_asked_for() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    fixture.plug("DP-1", (1920, 1080));
    fixture.plug_head(Head::physical("winit-1", (1280, 720)).of_kind(OutputKind::Nested));
    fixture.plug_head(Head::physical("VIRTUAL-1", (1280, 720)).of_kind(OutputKind::Virtual));
    fixture.plug_head(Head::physical("HEADLESS-1", (3840, 2160)).of_kind(OutputKind::Virtual));

    let names = |nested| -> Vec<String> {
        fixture
            .shell
            .persisted_monitors(nested)
            .map(|monitor| monitor.config().name.clone())
            .collect()
    };
    assert_eq!(names(NestedPersistence::Skip), ["DP-1"]);
    assert_eq!(names(NestedPersistence::Save), ["DP-1", "winit-1"]);
    Ok(())
}

#[test]
fn the_output_set_holds_persisted_monitors_lit_or_switched_off() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    fixture.plug_head(Head::physical("DP-1", (1920, 1080)).with_serial("A1"));
    fixture.plug_head(Head::physical("winit-1", (1280, 720)).of_kind(OutputKind::Nested));
    fixture.plug_head(Head::physical("VIRTUAL-1", (1280, 720)).of_kind(OutputKind::Virtual));
    fixture.shell.set_offline_heads(vec![
        OfflineHead::new("HDMI-A-1", "Test Monitor B2", OutputKind::Physical),
        OfflineHead::new("winit-2", "winit-2", OutputKind::Nested),
    ]);

    assert_eq!(
        output_set(&fixture.shell, NestedPersistence::Skip),
        ["Test Monitor A1", "Test Monitor B2"]
    );
    assert_eq!(
        output_set(&fixture.shell, NestedPersistence::Save),
        ["Test Monitor A1", "winit-1", "Test Monitor B2", "winit-2"]
    );
    Ok(())
}

fn focused_name(fixture: &Fixture) -> Option<String> {
    fixture
        .shell
        .focused_monitor()
        .map(|monitor| monitor.config().name.clone())
}

fn keyboard_name(fixture: &Fixture) -> Option<String> {
    fixture
        .shell
        .keyboard_monitor()
        .map(|monitor| monitor.config().name.clone())
}

#[test]
fn the_pointer_moves_the_focused_monitor_and_leaves_the_keyboard() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    fixture.plug("DP-1", (1920, 1080));
    fixture.plug("DP-2", (1280, 720));
    assert_eq!(focused_name(&fixture).as_deref(), Some("DP-1"));
    assert_eq!(keyboard_name(&fixture).as_deref(), Some("DP-1"));

    assert!(fixture.shell.focus_at((2000.0, 100.0).into()));
    assert_eq!(focused_name(&fixture).as_deref(), Some("DP-2"));
    assert_eq!(keyboard_name(&fixture).as_deref(), Some("DP-1"));

    assert!(fixture.shell.focus_keyboard_on_focused());
    assert_eq!(keyboard_name(&fixture).as_deref(), Some("DP-2"));
    Ok(())
}

#[test]
fn a_point_off_every_monitor_keeps_the_focused_one() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    fixture.plug("DP-1", (1920, 1080));
    fixture.plug("DP-2", (1280, 720));
    fixture.shell.focus_at((2000.0, 100.0).into());

    assert!(!fixture.shell.focus_at((2000.0, 900.0).into()));
    assert_eq!(focused_name(&fixture).as_deref(), Some("DP-2"));
    Ok(())
}

#[test]
fn unplugging_the_focused_monitor_hands_both_focuses_on() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let left = fixture.plug("DP-1", (1920, 1080));
    let middle = fixture.plug("DP-2", (1920, 1080));
    fixture.plug("DP-3", (1280, 720));
    fixture.shell.focus_at((2000.0, 100.0).into());
    fixture.shell.focus_keyboard_on_focused();

    fixture.unplug(&middle);
    fixture.shell.refresh();

    assert_eq!(focused_name(&fixture).as_deref(), Some("DP-3"));
    assert_eq!(keyboard_name(&fixture).as_deref(), Some("DP-3"));
    fixture.unplug(&left);
    assert_eq!(focused_name(&fixture).as_deref(), Some("DP-3"));
    assert_eq!(keyboard_name(&fixture).as_deref(), Some("DP-3"));
    Ok(())
}

#[test]
fn the_nearest_monitor_survives_when_the_focused_one_is_unplugged() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let left = fixture.plug("DP-1", (1920, 1080));
    let middle = fixture.plug("DP-2", (1920, 1080));
    let right = fixture.plug("DP-3", (1920, 1080));
    fixture.shell.focus_at((4000.0, 100.0).into());
    fixture.shell.focus_keyboard_on_focused();

    fixture.unplug(&right);
    assert_eq!(focused_name(&fixture).as_deref(), Some("DP-2"));
    assert_eq!(keyboard_name(&fixture).as_deref(), Some("DP-2"));

    fixture.unplug(&middle);
    assert_eq!(focused_name(&fixture).as_deref(), Some("DP-1"));
    assert!(fixture.shell.monitor(&left).is_some());
    Ok(())
}

#[test]
fn a_stashed_workspace_is_found_while_it_waits_and_comes_back_in_place() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let only = fixture.plug("DP-1", (1920, 1080));
    fixture.unplug(&only);
    assert!(fixture.shell.monitors().is_empty());
    assert_eq!(focused_name(&fixture), None);

    let waiting = Workspace::new(OutputId::next(), WorkspaceMode::Floating, Gaps::default());
    let waiting_id = waiting.id();
    fixture.shell.stash(vec![waiting]);
    let stashed_at = Location {
        output: STASH,
        workspace: waiting_id,
    };
    assert!(fixture.shell.workspace(stashed_at).is_some());

    let back = fixture.plug("DP-1", (1920, 1080));
    assert_eq!(fixture.workspace_ids(&back)?, [waiting_id]);
    assert!(fixture.shell.workspace(stashed_at).is_none());
    assert_eq!(focused_name(&fixture).as_deref(), Some("DP-1"));
    Ok(())
}

#[test]
fn the_keyboard_never_goes_to_a_hidden_monitor() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    fixture.plug("DP-1", (1920, 1080));
    let hidden = fixture.plug_head(
        Head::physical("HEADLESS-1", (3840, 2160))
            .of_kind(OutputKind::Virtual)
            .hidden(),
    );

    let hidden_id = fixture.monitor(&hidden)?.id();
    assert!(!fixture.shell.focus_keyboard_on(hidden_id));
    assert_eq!(keyboard_name(&fixture).as_deref(), Some("DP-1"));
    Ok(())
}

fn primary_name(fixture: &Fixture) -> Option<String> {
    fixture
        .shell
        .primary()
        .map(|monitor| monitor.config().name.clone())
}

fn configured_primary(primary_output: &str) -> Config {
    let mut config = Config::default();
    config.compositor.primary_output = Some(primary_output.to_owned());
    config
}

#[test]
fn the_configured_primary_wins_by_connector_or_identity() -> anyhow::Result<()> {
    let mut by_connector = Fixture::with_config(configured_primary("HDMI-A-1"))?;
    by_connector.plug("eDP-1", (1920, 1200));
    by_connector.plug("HDMI-A-1", (2560, 1440));
    assert_eq!(primary_name(&by_connector).as_deref(), Some("HDMI-A-1"));

    let mut by_identity = Fixture::with_config(configured_primary("Test Monitor S1"))?;
    by_identity.plug("eDP-1", (1920, 1200));
    by_identity.plug_head(Head::physical("DP-3", (2560, 1440)).with_serial("S1"));
    assert_eq!(primary_name(&by_identity).as_deref(), Some("DP-3"));
    Ok(())
}

#[test]
fn the_internal_panel_is_primary_when_nothing_is_configured() -> anyhow::Result<()> {
    let mut fixture = Fixture::with_config(configured_primary("DP-9"))?;
    fixture.plug("HDMI-A-1", (2560, 1440));
    fixture.plug("eDP-1", (1920, 1200));
    assert_eq!(primary_name(&fixture).as_deref(), Some("eDP-1"));
    Ok(())
}

#[test]
fn the_top_left_monitor_is_primary_without_a_panel() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    fixture.plug("DP-2", (2560, 1440));
    fixture.plug("DP-1", (1920, 1080));
    assert_eq!(primary_name(&fixture).as_deref(), Some("DP-2"));

    fixture.shell.set_primary_output(Some("DP-1".to_owned()));
    assert_eq!(primary_name(&fixture).as_deref(), Some("DP-1"));
    Ok(())
}

#[test]
fn physical_frames_leave_virtual_and_other_monitor_clocks_alone() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let physical = fixture.plug("DP-1", (1920, 1080));
    let other = fixture.plug("DP-2", (1920, 1080));
    let virtual_output =
        fixture.plug_head(Head::physical("VIRT-1", (800, 600)).of_kind(OutputKind::Virtual));
    let now = Duration::from_secs(3);
    for output in [&other, &virtual_output] {
        fixture
            .shell
            .monitor_mut(output)
            .unwrap()
            .tick_animation_clock(now);
    }
    fixture
        .shell
        .advance_output_animations(&physical, now + Duration::from_millis(16), None);
    for output in [&other, &virtual_output] {
        let dt = fixture
            .shell
            .monitor_mut(output)
            .unwrap()
            .tick_animation_clock(now + Duration::from_millis(7));
        assert!((dt - 0.007).abs() < 1e-6);
    }
    Ok(())
}

const SIXTY_HERTZ: Duration = Duration::from_nanos(16_666_667);

/// How far a workspace switch has come after its first frame, when the
/// output rested for `rest` before it.
fn first_switch_frame(rest: Duration) -> anyhow::Result<f64> {
    let mut fixture = Fixture::new()?;
    let output = fixture.plug("DP-1", (1920, 1080));
    let id = fixture.monitor(&output)?.id();
    fixture.shell.ensure_workspace(id, 1);
    let start = Duration::from_secs(3);
    fixture
        .shell
        .advance_output_animations(&output, start, None);

    assert!(fixture.shell.activate_index(id, 1));
    fixture
        .shell
        .advance_output_animations(&output, start + rest + SIXTY_HERTZ, None);
    fixture
        .monitor(&output)?
        .visible_workspaces()
        .map(|(_, position)| position.x)
        .find(|x| *x <= 0.0)
        .map(f64::abs)
        .context("no workspace is leaving")
}

#[test]
fn an_animation_starts_the_same_after_a_rest_as_on_a_busy_output() -> anyhow::Result<()> {
    let busy = first_switch_frame(Duration::ZERO)?;
    let rested = first_switch_frame(Duration::from_secs(30))?;
    assert!(busy > 0.0);
    assert!(
        (rested - busy).abs() < 0.01,
        "the first frame moved {rested} px after a rest and {busy} px without one"
    );
    Ok(())
}

#[test]
fn a_late_frame_in_the_middle_of_an_animation_catches_up() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let output = fixture.plug("DP-1", (1920, 1080));
    let monitor = fixture.shell.monitor_mut(&output).context("no monitor")?;
    let late = 0.03;
    monitor.note_motion(true);
    assert_eq!(monitor.motion_step(late), late);
    monitor.note_motion(false);
    assert!((monitor.motion_step(late) - SIXTY_HERTZ.as_secs_f32()).abs() < 1e-6);
    Ok(())
}
