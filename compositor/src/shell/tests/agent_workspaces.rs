//! Agent workspaces live on hidden outputs of their own: switching workspaces on the user's
//! monitor never reaches them, an agent output adds no workspace to the user's monitors, and
//! Space Control lays out one tile for each agent between the previews and the '+' tile.

use anyhow::Context;
use protocols::crownos_agent_workspace::WorkspaceState;

use super::{Fixture, Head};
use crate::shell::{
    agent_view::{AgentTile, AgentView},
    output_kind::OutputKind,
    workspace::WorkspaceRef,
};

fn agent_tile(number: u32, output: Option<crate::utils::id::OutputId>) -> AgentTile {
    AgentTile {
        number,
        output,
        paused: None,
        agent: "Claude".to_owned(),
        task: "Edit website text".to_owned(),
        color: 0x2483ff,
        state: WorkspaceState::Working,
    }
}

#[test]
fn switching_workspaces_never_lands_on_an_agent_workspace() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let user = fixture.plug("DP-1", (1920, 1080));
    let agent = fixture.plug_head(
        Head::physical("AGENT-1", (1920, 1080))
            .of_kind(OutputKind::Virtual)
            .hidden(),
    );
    let user_id = fixture.monitor(&user)?.id();
    fixture.shell.create_workspace(user_id);
    fixture.shell.focus_at((100.0, 100.0).into());

    for _ in 0..4 {
        fixture.shell.switch_workspace(WorkspaceRef::Relative(1));
    }

    let focused = fixture
        .shell
        .focused_monitor()
        .context("no focused monitor")?;
    assert_eq!(focused.id(), user_id);
    assert_eq!(focused.active_index(), 1);
    assert_eq!(fixture.monitor(&user)?.workspaces().len(), 2);
    assert_eq!(fixture.monitor(&agent)?.workspaces().len(), 1);
    Ok(())
}

#[test]
fn space_control_lays_out_a_tile_for_each_agent() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let user = fixture.plug("DP-1", (1920, 1080));
    let agent = fixture.plug_head(
        Head::physical("AGENT-1", (1920, 1080))
            .of_kind(OutputKind::Virtual)
            .hidden(),
    );
    let agent_id = fixture.monitor(&agent)?.id();
    fixture
        .shell
        .set_agent_tiles(vec![agent_tile(1, Some(agent_id)), agent_tile(2, None)]);

    let monitor = fixture.monitor(&user)?;
    assert_eq!(monitor.agent_tile_count(), 2);
    let user_id = monitor.id();
    fixture.shell.open_overview();
    let monitor = fixture
        .shell
        .monitor_by_id_mut(user_id)
        .context("the user's monitor is gone")?;
    monitor.with_spacecontrol(|space, monitor| space.resolve(monitor));
    let space = monitor.spacecontrol();
    let preview = space.bar().first().context("no preview")?.thumb;
    let first = space.agent_tile(0).context("no first agent tile")?.thumb;
    let second = space.agent_tile(1).context("no second agent tile")?.thumb;
    let add = space.add_tile().context("no '+' tile")?;
    assert!(preview.loc.x < first.loc.x);
    assert!(first.loc.x < second.loc.x);
    assert!(second.loc.x < add.loc.x);
    Ok(())
}

#[test]
fn a_watching_monitor_names_the_agent_output() -> anyhow::Result<()> {
    let mut fixture = Fixture::new()?;
    let user = fixture.plug("DP-1", (1920, 1080));
    let agent = fixture.plug_head(
        Head::physical("AGENT-1", (1920, 1080))
            .of_kind(OutputKind::Virtual)
            .hidden(),
    );
    let (user_id, agent_id) = (fixture.monitor(&user)?.id(), fixture.monitor(&agent)?.id());
    fixture
        .shell
        .monitor_by_id_mut(user_id)
        .context("the user's monitor is gone")?
        .set_agent_view(Some(AgentView::watching(agent_id, 0x2483ff, false)));

    let viewer = fixture.shell.viewer_of(&agent).context("nobody watches")?;
    assert_eq!(viewer.id(), user_id);
    assert_eq!(viewer.watched_agent_output(), Some(agent_id));
    Ok(())
}
