//! Commits on the surface of a popup that is already gone.
//!
//! A toolkit closes a menu by destroying the `xdg_popup` and then commits a
//! null buffer on the `wl_surface`. smithay clears the state of the popup but
//! keeps its commit check on the surface. The check then finds no parent and
//! logs "surface missing from known popups" as an error. Giving the surface
//! its last parent back lets the check pass.

use std::sync::{Mutex, PoisonError};

use smithay::{
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    wayland::{
        compositor::{CompositorHandler, SurfaceData, add_pre_commit_hook, with_states},
        shell::xdg::{PopupSurface, XdgPopupSurfaceData},
    },
};

#[derive(Default)]
struct LastParent(Mutex<Option<WlSurface>>);

fn set_last_parent(states: &SurfaceData, parent: Option<WlSurface>) {
    let last = states
        .data_map
        .get_or_insert_threadsafe(LastParent::default);
    *last.0.lock().unwrap_or_else(PoisonError::into_inner) = parent;
}

/// Call for each new popup: its surface can be the one of an earlier popup.
pub fn popup_created(popup: &PopupSurface) {
    with_states(popup.wl_surface(), |states| set_last_parent(states, None));
}

/// Call from `XdgShellHandler::popup_destroyed`, which still knows the parent.
pub fn popup_destroyed(popup: &PopupSurface) {
    let parent = popup.get_parent_surface();
    with_states(popup.wl_surface(), |states| set_last_parent(states, parent));
}

/// Call for each new surface. Hooks run in the order they were added, and
/// smithay adds its check with the popup role, so this one runs first.
pub fn accept_commits_after_popup<D: CompositorHandler + 'static>(surface: &WlSurface) {
    add_pre_commit_hook::<D, _>(surface, |_, _, surface| {
        with_states(surface, |states| {
            let parent = states
                .data_map
                .get::<LastParent>()
                .and_then(|last| last.0.lock().unwrap_or_else(PoisonError::into_inner).take());
            if let Some(parent) = parent
                && let Some(popup) = states.data_map.get::<XdgPopupSurfaceData>()
            {
                popup
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .parent
                    .get_or_insert(parent);
            }
        });
    });
}
