use smithay::utils::{Logical, Rectangle};

use crate::{
    closing::ClosingWindow,
    layout::{
        Direction, Gaps, LayoutInput, LayoutOp, LayoutOutput, TileInfo, TilingLayout,
        WorkspaceMode, placement,
    },
    morph::IconOrigin,
    tile::{StackLayer, Tile, WindowState},
    utils::id::{OutputId, WindowId, WorkspaceId},
};

/// How an action names a workspace. Resolving it is the workspace list's job,
/// not the parser's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceRef {
    /// Zero-based index on the active output, clamped to the list.
    Index(usize),
    /// Offset from the active workspace. Does not wrap.
    Relative(i32),
    Previous,
}

/// What changed since the last refresh.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Dirty {
    /// Membership, order or window state changed — rerun the layout.
    pub layout: bool,
    /// Only focus moved — restamp activation, no relayout.
    pub focus: bool,
    /// The usable area moved — rearrange layers, then relayout.
    pub area: bool,
}

impl Dirty {
    pub fn any(self) -> bool {
        self.layout || self.focus || self.area
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

pub struct Workspace {
    id: WorkspaceId,
    output: OutputId,

    /// One `Vec` for both kinds. The `Tiled` subsequence is layout order; the
    /// floating subsequence is back-to-front z-order. They never interleave
    /// semantically, so a single list means one place to look a window up, one
    /// to iterate for rendering, and one to keep the indices honest.
    tiles: Vec<Tile>,
    /// Windows whose client is gone, drawn from a snapshot while they shrink
    /// away. Frontmost first, like `stacking_order`.
    closing: Vec<ClosingWindow>,

    focus: Option<WindowId>,
    /// Most-recently-used, so closing a dialog returns you to what you were
    /// doing rather than to whatever tile shifted into the slot.
    focus_stack: Vec<WindowId>,

    /// This workspace's own regime. Nothing outside it has a say: the config
    /// value seeds it at construction and never again, so switching one
    /// workspace to floating leaves every other one alone.
    mode: WorkspaceMode,
    /// Kept across a trip through floating, so returning to tiling restores the
    /// master ratio the user had set.
    tiling: TilingLayout,

    /// Workspace-local, exclusive zones and the outer gap already subtracted.
    area: Rectangle<i32, Logical>,
    /// The full output, workspace-local. Fullscreen uses this instead.
    output_area: Rectangle<i32, Logical>,
    gaps: Gaps,

    pub dirty: Dirty,

    scratch_in: Vec<TileInfo>,
    scratch_out: LayoutOutput,
}

impl Workspace {
    pub fn new(output: OutputId, mode: WorkspaceMode, gaps: Gaps) -> Self {
        Self {
            id: WorkspaceId::next(),
            output,
            tiles: Vec::new(),
            closing: Vec::new(),
            focus: None,
            focus_stack: Vec::new(),
            mode,
            tiling: TilingLayout::default(),
            area: Rectangle::default(),
            output_area: Rectangle::default(),
            gaps,
            dirty: Dirty::default(),
            scratch_in: Vec::new(),
            scratch_out: LayoutOutput::default(),
        }
    }

    pub fn id(&self) -> WorkspaceId {
        self.id
    }

    pub fn output(&self) -> OutputId {
        self.output
    }

    pub fn set_output(&mut self, output: OutputId) {
        self.output = output;
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    pub fn len(&self) -> usize {
        self.tiles.len()
    }

    pub fn tiles(&self) -> &[Tile] {
        &self.tiles
    }

    /// Front-to-back: fullscreen above floating above tiled, topmost first.
    ///
    /// Rendering and hit-testing both go through this, so they cannot disagree
    /// about what is on top.
    pub fn stacking_order(&self) -> impl DoubleEndedIterator<Item = &Tile> {
        let tiles = &self.tiles;
        let layer = move |layer: StackLayer| {
            tiles
                .iter()
                .rev()
                .filter(move |tile| tile.is_shown() && tile.stack_layer() == layer)
        };
        layer(StackLayer::Fullscreen)
            .chain(layer(StackLayer::Floating))
            .chain(layer(StackLayer::Tiled))
    }

    /// Minimized windows that have finished shrinking into their icon, which
    /// `stacking_order` leaves out. Most recently raised first.
    pub fn tucked_away(&self) -> impl Iterator<Item = &Tile> {
        self.tiles.iter().rev().filter(|tile| !tile.is_shown())
    }

    pub fn tiles_mut(&mut self) -> &mut [Tile] {
        &mut self.tiles
    }

    pub fn closing(&self) -> &[ClosingWindow] {
        &self.closing
    }

    pub fn closing_mut(&mut self) -> &mut Vec<ClosingWindow> {
        &mut self.closing
    }

    pub fn tile(&self, id: WindowId) -> Option<&Tile> {
        self.tiles.iter().find(|tile| tile.id() == id)
    }

    pub fn tile_mut(&mut self, id: WindowId) -> Option<&mut Tile> {
        self.tiles.iter_mut().find(|tile| tile.id() == id)
    }

    pub fn contains(&self, id: WindowId) -> bool {
        self.tiles.iter().any(|tile| tile.id() == id)
    }

    pub fn focus(&self) -> Option<WindowId> {
        self.focus
    }

    pub fn area(&self) -> Rectangle<i32, Logical> {
        self.area
    }

    pub fn output_area(&self) -> Rectangle<i32, Logical> {
        self.output_area
    }

    pub fn gaps(&self) -> Gaps {
        self.gaps
    }

    /// At most one, kept so by [`Self::claim_fullscreen`].
    pub fn fullscreen(&self) -> Option<WindowId> {
        self.tiles
            .iter()
            .find(|tile| !tile.is_minimized() && tile.state() == WindowState::Fullscreen)
            .map(Tile::id)
    }

    /// Restores every other fullscreen window when window `id` is fullscreen
    /// on screen: two would both claim the output.
    pub fn claim_fullscreen(&mut self, id: WindowId) {
        let claims = |tile: &Tile| !tile.is_minimized() && tile.state() == WindowState::Fullscreen;
        if !self.tile(id).is_some_and(claims) {
            return;
        }
        for tile in self
            .tiles
            .iter_mut()
            .filter(|tile| tile.id() != id && claims(tile))
        {
            tile.restore();
        }
        self.dirty.layout = true;
    }

    pub fn mode(&self) -> WorkspaceMode {
        self.mode
    }

    /// Switches the regime, converting every window that was following the old
    /// one.
    ///
    /// The conversion only retargets each tile, so the springs in `TileAnim`
    /// carry the windows to their new places — the transition needs no
    /// animation machinery of its own.
    pub fn set_mode(&mut self, mode: WorkspaceMode) -> bool {
        if self.mode == mode {
            return false;
        }
        self.mode = mode;

        let area = self.area;
        match mode {
            WorkspaceMode::Floating => {
                for (cascade, tile) in self.tiles.iter_mut().enumerate() {
                    if tile.state().is_tiled() {
                        tile.float_into(area, cascade);
                    }
                }
                self.raise_focused();
            }
            WorkspaceMode::Tiling => {
                for tile in &mut self.tiles {
                    if tile.state().floats_above() {
                        tile.set_state(WindowState::Tiled);
                    }
                }
            }
        }

        self.dirty.layout = true;
        true
    }

    pub fn set_area(
        &mut self,
        area: Rectangle<i32, Logical>,
        output_area: Rectangle<i32, Logical>,
    ) {
        if self.area == area && self.output_area == output_area {
            return;
        }
        self.area = area;
        self.output_area = output_area;
        self.dirty.layout = true;
    }

    pub fn set_gaps(&mut self, gaps: Gaps) {
        if self.gaps != gaps {
            self.gaps = gaps;
            self.dirty.layout = true;
        }
    }

    // Membership changes must also update the shell location index.

    pub fn push_tile(&mut self, mut tile: Tile) {
        let id = tile.id();

        // A window opening on a floating workspace floats, whatever it arrived
        // as. Without this a new window would be laid out by the tiling layout
        // on a workspace that has none — the single place a tile joins a
        // workspace is the only place that cannot be forgotten.
        if self.mode.is_floating() && tile.state().is_tiled() {
            tile.float_into(self.area, self.tiles.len());
        }

        // Floating windows go to the front of their subsequence (topmost);
        // tiled windows append in layout order.
        if tile.floats() {
            self.tiles.push(tile);
        } else {
            let insert_at = self
                .tiles
                .iter()
                .position(Tile::floats)
                .unwrap_or(self.tiles.len());
            self.tiles.insert(insert_at, tile);
        }
        self.focus_stack.push(id);
        self.claim_fullscreen(id);
        self.dirty.layout = true;
    }

    pub fn take_tile(&mut self, id: WindowId) -> Option<Tile> {
        let index = self.tiles.iter().position(|tile| tile.id() == id)?;
        let tile = self.tiles.remove(index);

        // Doing it here rather than in `Shell::remove_tile` means it cannot be
        // forgotten by a new call site.
        self.tiling.forget(id);
        self.focus_stack.retain(|existing| *existing != id);
        if self.focus == Some(id) {
            self.focus = self.most_recent_unminimized();
            self.raise_focused();
            self.dirty.focus = true;
        }

        self.dirty.layout = true;
        Some(tile)
    }

    /// Puts `tile` exactly where window `old` is: the same slot in the layout
    /// order, the same place in the stacking and focus order. Hands `tile`
    /// back when `old` is not here.
    pub fn replace_tile(&mut self, old: WindowId, tile: Tile) -> Result<Tile, Box<Tile>> {
        let Some(slot) = self.tiles.iter_mut().find(|slot| slot.id() == old) else {
            return Err(Box::new(tile));
        };
        let id = tile.id();
        let replaced = std::mem::replace(slot, tile);
        self.tiling.forget(old);
        for entry in self.focus_stack.iter_mut().filter(|entry| **entry == old) {
            *entry = id;
        }
        if self.focus == Some(old) {
            self.focus = Some(id);
            self.dirty.focus = true;
        }
        self.lift_if_floating(id);
        self.dirty.layout = true;
        Ok(replaced)
    }

    /// Moves window `id` to the top of the floating windows when it floats
    /// but still sits among the tiled ones, where [`Self::push_tile`] would
    /// have put it. Only the focused window stays above it.
    pub fn lift_if_floating(&mut self, id: WindowId) {
        if let Some(index) = self.tiles.iter().position(|tile| tile.id() == id) {
            lift_floating(&mut self.tiles, index, Tile::floats);
        }
        self.raise_focused();
    }

    /// Puts the focused window on top of the other floating ones, if it
    /// floats itself.
    pub fn raise_focused(&mut self) {
        let focused = self
            .tiles
            .iter()
            .position(|tile| Some(tile.id()) == self.focus && tile.floats());
        if let Some(index) = focused {
            let tile = self.tiles.remove(index);
            self.tiles.push(tile);
        }
    }

    /// Every window, most recently focused first.
    pub fn recent_windows(&self) -> impl Iterator<Item = WindowId> + Clone + '_ {
        self.focus_stack.iter().rev().copied()
    }

    fn most_recent_unminimized(&self) -> Option<WindowId> {
        self.recent_windows()
            .find(|id| self.tile(*id).is_some_and(|tile| !tile.is_minimized()))
    }

    pub fn focus_window(&mut self, id: WindowId) -> bool {
        if self.focus == Some(id) {
            // A window that opened without focus may cover this one.
            self.raise_focused();
            return false;
        }
        if !self.contains(id) {
            return false;
        }
        self.focus = Some(id);
        self.raise_focused();
        self.focus_stack.retain(|existing| *existing != id);
        self.focus_stack.push(id);
        self.dirty.focus = true;
        true
    }

    /// Takes a window out of the layout and sends it into `origin`, handing
    /// focus to the most recent window still on screen.
    pub fn minimize(&mut self, id: WindowId, origin: IconOrigin) -> bool {
        let Some(tile) = self.tile_mut(id).filter(|tile| !tile.is_minimized()) else {
            return false;
        };
        tile.minimize(origin);
        if self.focus == Some(id) {
            self.focus = self.most_recent_unminimized();
            self.raise_focused();
            self.dirty.focus = true;
        }
        self.dirty.layout = true;
        true
    }

    /// Brings a minimized window back into the layout, growing out of
    /// `origin`. Focusing it is the caller's call.
    pub fn unminimize(&mut self, id: WindowId, origin: IconOrigin) -> bool {
        let Some(tile) = self.tile_mut(id).filter(|tile| tile.is_minimized()) else {
            return false;
        };
        tile.unminimize(origin);
        self.claim_fullscreen(id);
        self.dirty.layout = true;
        true
    }

    /// Brings a minimized window back into the layout with no morph.
    pub fn unminimize_in_place(&mut self, id: WindowId) -> bool {
        let Some(tile) = self.tile_mut(id).filter(|tile| tile.is_minimized()) else {
            return false;
        };
        tile.unminimize_in_place();
        self.claim_fullscreen(id);
        self.dirty.layout = true;
        true
    }

    /// The tiling layout's own answer, falling back to list order.
    ///
    /// The fallback is what makes vertical movement work, where the layout only
    /// has an opinion about crossing the master/stack split.
    pub fn neighbour(&self, from: WindowId, dir: Direction) -> Option<WindowId> {
        let tiles: Vec<TileInfo> = in_layout(&self.tiles).map(Tile::info).collect();

        if let Some(id) = self.tiling.neighbour(&tiles, from, dir) {
            return Some(id);
        }

        let index = tiles.iter().position(|tile| tile.id == from)?;
        let next = match dir {
            Direction::Left | Direction::Up => index.checked_sub(1)?,
            Direction::Right | Direction::Down => index + 1,
        };
        tiles.get(next).map(|tile| tile.id)
    }

    /// Swaps two windows' places in the layout order.
    pub fn swap(&mut self, a: WindowId, b: WindowId) -> bool {
        let (Some(x), Some(y)) = (
            self.tiles.iter().position(|tile| tile.id() == a),
            self.tiles.iter().position(|tile| tile.id() == b),
        ) else {
            return false;
        };
        if x == y {
            return false;
        }
        self.tiles.swap(x, y);
        self.dirty.layout = true;
        true
    }

    pub fn apply_layout_op(&mut self, op: LayoutOp) -> bool {
        self.scratch_in.clear();
        self.scratch_in
            .extend(in_layout(&self.tiles).map(Tile::info));

        let input = LayoutInput {
            area: self.area,
            gaps: self.gaps,
            focused: self.focus,
            tiles: &self.scratch_in,
        };

        let changed = self.tiling.apply(op, &input);
        self.dirty.layout |= changed;
        changed
    }

    /// Assigns every tile a target rect. Returns the ids whose size changed, so
    /// the caller knows exactly who needs a configure.
    pub fn arrange(&mut self, resized: &mut Vec<WindowId>) {
        let fullscreen = self.fullscreen();
        let (area, output_area, gaps) = (self.area, self.output_area, self.gaps);

        self.scratch_in.clear();
        self.scratch_in.extend(
            in_layout(&self.tiles)
                .filter(|tile| Some(tile.id()) != fullscreen)
                .map(Tile::info),
        );

        if self.scratch_in.is_empty() {
            self.scratch_out.clear();
        } else {
            let input = LayoutInput {
                area,
                gaps,
                focused: self.focus,
                tiles: &self.scratch_in,
            };
            self.tiling.arrange(&input, &mut self.scratch_out);
            debug_assert_eq!(
                self.scratch_out.rects.len(),
                self.scratch_in.len(),
                "the tiling layout must return exactly one rect per tile"
            );
        }

        let mut next = 0;
        for tile in self.tiles.iter_mut().filter(|tile| !tile.is_minimized()) {
            // Every state but `Floating` has the compositor dictating a size,
            // which is what takes the decision away from the client for good.
            if !tile.state().is_floating() {
                tile.claim_size();
            }

            // An app that keeps its aspect ratio fills as much of the place
            // it is given as the ratio allows. Fullscreen is the exception:
            // it covers the output, and Android letterboxes the app itself.
            let rect = match tile.state() {
                WindowState::Fullscreen => output_area,
                WindowState::Maximized => tile.fit_slot(area),
                WindowState::Snapped(zone) => tile.fit_slot(zone.rect(area, gaps)),
                // Free to hang off any edge the drag took it over, but never
                // so far that there is nothing left to catch it by.
                WindowState::Floating => {
                    placement::keep_reachable(tile.floating_rect(), area, tile.insets().top)
                }
                WindowState::Tiled => {
                    // A fullscreen window is excluded from the layout, so it
                    // keeps whatever it had until it comes back.
                    if Some(tile.id()) == fullscreen {
                        tile.target()
                    } else {
                        let rect = self.scratch_out.rects.get(next).copied().unwrap_or(area);
                        next += 1;
                        tile.fit_slot(rect)
                    }
                }
            };

            if tile.set_target(rect) {
                resized.push(tile.id());
            }
        }
    }
}

impl std::fmt::Debug for Workspace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Workspace")
            .field("id", &self.id)
            .field("mode", &self.mode)
            .field("tiles", &self.tiles.len())
            .field("focus", &self.focus)
            .finish_non_exhaustive()
    }
}

/// The windows that have a place in the tiling layout, in layout order.
fn in_layout(tiles: &[Tile]) -> impl Iterator<Item = &Tile> {
    tiles
        .iter()
        .filter(|tile| tile.state().is_tiled() && !tile.is_minimized())
}

/// Moves the entry at `index` to the end of `entries` when it floats and an
/// entry that does not float comes after it. Floating entries stay after all
/// the others, so they draw and take input above them.
fn lift_floating<T>(entries: &mut Vec<T>, index: usize, floats: impl Fn(&T) -> bool) {
    let below_a_tiled_entry = entries.get(index).is_some_and(&floats)
        && entries.iter().skip(index + 1).any(|entry| !floats(entry));
    if below_a_tiled_entry {
        let entry = entries.remove(index);
        entries.push(entry);
    }
}

#[cfg(test)]
mod tests {
    use super::lift_floating;

    fn floats(entry: &(char, bool)) -> bool {
        entry.1
    }

    #[test]
    fn a_floating_entry_among_tiled_ones_moves_to_the_top() {
        let mut entries = vec![('a', false), ('b', true), ('c', false), ('d', true)];
        lift_floating(&mut entries, 1, floats);
        assert_eq!(
            entries,
            vec![('a', false), ('c', false), ('d', true), ('b', true)]
        );
    }

    #[test]
    fn entries_already_in_place_stay() {
        let in_place = vec![('a', false), ('b', false), ('c', true), ('d', true)];
        for index in 0..=in_place.len() {
            let mut entries = in_place.clone();
            lift_floating(&mut entries, index, floats);
            assert_eq!(entries, in_place, "index {index}");
        }
    }
}
