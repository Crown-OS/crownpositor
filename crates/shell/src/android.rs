//! What an Android task window adds to its tile, from its
//! `crownos_android_toplevel_v1`.

use protocols::crownos_android_shell::{AndroidDetails, SizeLock, TitleColor};

/// The extras of one Android task window: how it may be resized and the
/// colour of its title bar. A window with these also gets a Back button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AndroidWindow {
    pub size_lock: SizeLock,
    pub title_color: Option<TitleColor>,
}

impl From<&AndroidDetails> for AndroidWindow {
    fn from(details: &AndroidDetails) -> Self {
        Self {
            size_lock: details.size_lock(),
            title_color: details.title_color,
        }
    }
}
