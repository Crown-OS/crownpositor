use crate::{shell::Shell, utils::id::WindowId};
pub use crownpositor_shell::android::AndroidWindow;
impl Shell {
    /// Gives window `id` its Android extras, or takes them away. Returns
    /// whether anything changed, which the frame has to be redrawn for.
    pub fn set_android_window(&mut self, id: WindowId, android: Option<AndroidWindow>) -> bool {
        let Some(area) = self
            .location(id)
            .and_then(|location| self.workspace(location))
            .map(|workspace| workspace.area())
        else {
            return false;
        };
        let changed = self
            .tile_mut(id)
            .is_some_and(|tile| tile.set_android(android, area));
        if changed {
            self.mark_dirty(id);
        }
        changed
    }
}
