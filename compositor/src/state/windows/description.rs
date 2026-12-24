//! What the directory says about a window in words. Reading it copies strings
//! and runs the privacy rules, for every window in every loop iteration, so
//! each part is kept and read again only after it changed.

use std::sync::Arc;

use protocols::crownos_context::{Sandbox, Sensitivity};
use smithay::reexports::wayland_server::{
    DisplayHandle, Resource, protocol::wl_surface::WlSurface,
};

use super::PrivacyRules;
use crate::{shell::Location, state::ClientState};

pub struct Description {
    pub identifier: Arc<str>,
    pub pid: i32,
    pub sandbox: Sandbox,
    pub label: Label,
    pub place: Place,
}

/// What the window calls itself, and what the privacy rules say about that.
#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub app_id: Arc<str>,
    pub title: Arc<str>,
    pub sensitivity: Sensitivity,
}

impl Label {
    pub fn read(app_id: &str, title: &str, rules: &PrivacyRules) -> Self {
        Self {
            app_id: app_id.into(),
            title: title.into(),
            sensitivity: rules.sensitivity(app_id, title),
        }
    }

    pub fn refresh(&mut self, app_id: &str, title: &str, rules: &PrivacyRules) {
        if *self.app_id != *app_id || *self.title != *title {
            *self = Self::read(app_id, title, rules);
        }
    }
}

/// The names clients know a location by. An id never names another output or
/// workspace, so they change only when the window moves.
pub struct Place {
    location: Location,
    pub output: Arc<str>,
    pub workspace: Arc<str>,
}

impl Place {
    pub fn new(location: Location, output: String, workspace: String) -> Self {
        Self {
            location,
            output: output.into(),
            workspace: workspace.into(),
        }
    }

    pub fn is_at(&self, location: Location) -> bool {
        self.location == location
    }
}

/// The process that owns `surface`, or 0 when it is unknown.
pub fn pid_of(surface: &WlSurface, display: &DisplayHandle) -> i32 {
    surface
        .client()
        .and_then(|client| client.get_credentials(display).ok())
        .map(|credentials| credentials.pid)
        .unwrap_or(0)
}

pub fn sandbox_of(surface: &WlSurface) -> Sandbox {
    let Some(client) = surface.client() else {
        return Sandbox::default();
    };
    client
        .get_data::<ClientState>()
        .and_then(|state| state.security_context.as_ref())
        .map(|context| Sandbox {
            engine: context.sandbox_engine.clone().unwrap_or_default(),
            app_id: context.app_id.clone().unwrap_or_default(),
            instance_id: context.instance_id.clone().unwrap_or_default(),
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use crownos_config::schema::VisualContext;

    use super::*;

    #[test]
    fn a_kept_label_equals_one_that_is_read_again() {
        let rules = PrivacyRules::new(&VisualContext {
            excluded_apps: vec!["*bank*".to_owned()],
            private_titles: vec!["Private Browsing".to_owned()],
            ..VisualContext::default()
        });
        let mut kept = Label::read("kitty", "~", &rules);
        assert_eq!(kept.sensitivity, Sensitivity::empty());
        for (app_id, title) in [
            ("kitty", "~"),
            ("kitty", "Private Browsing"),
            ("kitty", "~"),
            ("com.mybank.app", "~"),
            ("com.mybank.app", "Private Browsing"),
            ("", ""),
        ] {
            kept.refresh(app_id, title, &rules);
            assert_eq!(kept, Label::read(app_id, title, &rules));
        }
    }

    #[test]
    fn an_unchanged_label_is_not_copied() {
        let rules = PrivacyRules::new(&VisualContext::default());
        let mut kept = Label::read("kitty", "~", &rules);
        let before = kept.clone();
        kept.refresh("kitty", "~", &rules);
        assert!(Arc::ptr_eq(&kept.app_id, &before.app_id));
        assert!(Arc::ptr_eq(&kept.title, &before.title));
    }
}
