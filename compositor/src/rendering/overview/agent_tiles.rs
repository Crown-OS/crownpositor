//! The agent workspace tiles in Space Control's bar: a preview of the agent's
//! windows with a glow in the agent's colour and the task tag under it. A tile
//! the user took over has no glow, shows the windows the user now holds, and
//! carries a button to resume the agent and one to stop it.

use protocols::crownos_agent_workspace::WorkspaceState;
use smithay::{
    backend::renderer::{ImportAll, ImportMem, Renderer},
    utils::{Logical, Point, Rectangle},
};
use spacecontrol::scene;

use crate::{
    rendering::{
        blur::GlassKind,
        decorate::TileDecorator,
        decoration::GlowRequest,
        painter::{Backing, Painter, Thumbnail},
    },
    shell::{Shell, agent_view::AgentTile, monitor::Monitor, overview::TileIds},
    state::agent_workspaces::palette,
};

/// How far the glow reaches past the tile, in logical pixels.
const GLOW_REACH: f64 = 12.0;
const FINISHED_GLOW: f32 = 0.6;
const PAUSED_TAG: [f32; 4] = [0.67, 0.67, 0.67, 1.0];
const GLYPH: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
/// The tag is the agent's colour lifted toward white, so it reads on the dimmed backdrop.
const TAG_LIFT: f32 = 0.35;
const RESUME_GLYPH: &str = "→";
const STOP_GLYPH: &str = "×";

/// Where the resume button sits on a paused tile: the stop button's place, mirrored.
pub fn resume_button(thumb: Rectangle<f64, Logical>) -> Rectangle<f64, Logical> {
    let stop = scene::close_button(thumb);
    let inset = stop.loc.y - thumb.loc.y;
    Rectangle::new(Point::from((thumb.loc.x + inset, stop.loc.y)), stop.size)
}

impl<R, D> Painter<'_, '_, R, D>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + 'static,
    D: TileDecorator<R>,
{
    pub(super) fn agent_tiles(&mut self, monitor: &Monitor, shell: &Shell) {
        let space = monitor.spacecontrol();
        let reveal = space.overview().bar();
        if reveal <= 0.0 {
            return;
        }
        for (index, tile) in shell.agent_tiles().iter().enumerate() {
            let (Some(slot), Some(ids)) = (space.agent_tile(index), space.ids().agent(index))
            else {
                continue;
            };
            self.agent_tile(monitor, shell, tile, slot, ids, reveal as f32);
        }
    }

    fn agent_tile(
        &mut self,
        monitor: &Monitor,
        shell: &Shell,
        tile: &AgentTile,
        slot: scene::Slot,
        ids: &TileIds,
        alpha: f32,
    ) {
        let rect = slot.thumb;
        let paused = tile.state == WorkspaceState::Paused;
        let (tag, colour) = match tile.state {
            WorkspaceState::Working => (tile.task.clone(), lifted(tile.color)),
            WorkspaceState::Finished => (format!("{} · Done", tile.task), lifted(tile.color)),
            WorkspaceState::Paused => (format!("{} · Paused", tile.task), PAUSED_TAG),
        };
        self.label(&tag, scene::centre(slot.label), colour, alpha);

        if paused {
            self.tile_glyph(ids, 0, resume_button(rect), RESUME_GLYPH, alpha);
            self.tile_glyph(ids, 1, scene::close_button(rect), STOP_GLYPH, alpha);
        } else {
            let strength = match tile.state {
                WorkspaceState::Finished => FINISHED_GLOW,
                _ => 1.0,
            };
            let reach = Rectangle::new(
                rect.loc - Point::from((GLOW_REACH, GLOW_REACH)),
                (
                    rect.size.w + 2.0 * GLOW_REACH,
                    rect.size.h + 2.0 * GLOW_REACH,
                )
                    .into(),
            );
            let area = self.physical(reach);
            let request = GlowRequest {
                area,
                color: tile.color,
                alpha: alpha * strength,
                turns: 0.0,
                density: self.scale.x,
                scale: 1.0,
            };
            if let Some(glow) = self.decorator.agent_glow(self.renderer, request) {
                self.push(glow);
            }
        }

        let workspace = match (tile.output, tile.paused) {
            (Some(output), _) => shell
                .monitor_by_id(output)
                .map(|agent| (agent, agent.active())),
            (None, Some((output, workspace))) => shell
                .monitor_by_id(output)
                .and_then(|owner| Some((owner, owner.workspace(workspace)?))),
            (None, None) => None,
        };
        let clip = self.physical(rect);
        if let Some((owner, workspace)) = workspace {
            let area = owner.usable();
            for window in workspace.stacking_order() {
                self.thumbnail(Thumbnail {
                    tile: window,
                    rect: scene::inside(window.target(), area, rect),
                    clip: Some(clip),
                    alpha,
                    backing: Backing::Bare,
                    radius: None,
                });
            }
        }

        let shrink = rect.size.w / f64::from(monitor.usable().size.w.max(1));
        let inset = (f64::from(monitor.gaps().outer) * self.scale.x) as f32;
        let radius = (self.radius + inset) * shrink as f32;
        self.glass(
            ids.glass.clone(),
            GlassKind::Window,
            clip,
            radius,
            shrink,
            alpha,
        );
    }

    /// A glyph on a disc of glass, as the '×' of a workspace preview.
    fn tile_glyph(
        &mut self,
        ids: &TileIds,
        which: usize,
        button: Rectangle<f64, Logical>,
        glyph: &str,
        alpha: f32,
    ) {
        self.label(glyph, scene::centre(button), GLYPH, alpha);
        let geometry = self.physical(button);
        self.glass(
            ids.glyph[which].clone(),
            GlassKind::Window,
            geometry,
            geometry.size.w as f32 / 2.0,
            1.0,
            alpha,
        );
    }
}

fn lifted(color: u32) -> [f32; 4] {
    let [red, green, blue, _] = palette::rgba(color, 1.0);
    let lift = |channel: f32| channel + (1.0 - channel) * TAG_LIFT;
    [lift(red), lift(green), lift(blue), 1.0]
}
