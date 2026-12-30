pub mod repeat;
pub mod rules;
pub mod startup;
pub mod watch;

pub use crownos_config::schema::{
    AccessDecision, Agents, AnimationProfile, AppAction, AppActions, AppKeybind, Binding,
    CloseAnimation, Compositor, ContextAccess, EdgeGlow, GamingOptions, Glass as GlassSettings,
    Input, Lock, MinimizeAnimation, OutputLayout, OutputSetting, OutputTransform, Theme,
    VisualContext, Vrr, WindowRule, WorkspaceMode,
};
pub use crownos_config::{Appearance, Display, Keybinds};
pub use repeat::repeat_info;
pub use rules::{ResolvedRule, WindowRules};
pub use startup::split_argv;
pub use watch::{PointerSetting, Update, Watch};

use crownos_config::{PatchError, load, load_strict, save};
use serde::{Serialize, de::DeserializeOwned};

/// Grants are read strictly: a file that does not parse gives no grants for
/// now, and is never replaced with defaults.
fn load_context_access() -> ContextAccess {
    load_strict(ContextAccess::SECTION).unwrap_or_else(|error| {
        tracing::warn!(%error, "context_access.ron does not parse; no app gets context");
        ContextAccess::default()
    })
}

/// Reads a section, edits it and writes it back. A file that does not parse is
/// one the user is halfway through editing: it is an error and stays as it is,
/// because writing over it would lose every setting it holds.
pub fn edit_section<T: DeserializeOwned + Serialize + Default>(
    section: &str,
    edit: impl FnOnce(&mut T),
) -> Result<T, PatchError> {
    let mut value: T = load_strict(section)?;
    edit(&mut value);
    save(section, &value)?;
    Ok(value)
}

fn load_or_defaults<T: DeserializeOwned + Serialize + Default>(section: &str) -> T {
    load_strict(section).unwrap_or_else(|error| {
        tracing::warn!(%error, section, "the defaults are used");
        // Not `T::default()`: the distro and the machine can set other defaults.
        load(section)
    })
}

fn reload<T: DeserializeOwned + Serialize + Default + Clone>(section: &str, current: &T) -> T {
    load_strict(section).unwrap_or_else(|error| {
        tracing::warn!(%error, section, "the settings in use stay");
        current.clone()
    })
}

#[derive(Debug, Default)]
pub struct Config {
    pub compositor: Compositor,
    pub keybinds: Keybinds,
    pub appearance: Appearance,
    pub display: Display,
    pub glass: GlassSettings,
    pub lock: Lock,
    pub theme: Theme,
    pub window_rules: WindowRules,
    pub agents: Agents,
    pub visual_context: VisualContext,
    pub context_access: ContextAccess,
    pub input: Input,
}

impl Config {
    /// Reads every section the compositor cares about. A section that does not
    /// parse gets its defaults, so that the session starts.
    pub fn load() -> Self {
        let compositor: Compositor = load_or_defaults(Compositor::SECTION);

        Self {
            window_rules: WindowRules::compile(&compositor.window_rules),
            compositor,
            keybinds: load_or_defaults(Keybinds::SECTION),
            appearance: load_or_defaults(Appearance::SECTION),
            display: load_or_defaults(Display::SECTION),
            glass: load_or_defaults(GlassSettings::SECTION),
            lock: load_or_defaults(Lock::SECTION),
            theme: load_or_defaults(Theme::SECTION),
            agents: load_or_defaults(Agents::SECTION),
            visual_context: load_or_defaults(VisualContext::SECTION),
            context_access: load_context_access(),
            input: load_or_defaults(Input::SECTION),
        }
    }

    /// Reads every section again. A section that does not parse keeps the
    /// values in use: a typo in one file must not reset it to the defaults.
    pub fn reload(&self) -> Self {
        let compositor: Compositor = reload(Compositor::SECTION, &self.compositor);

        Self {
            window_rules: WindowRules::compile(&compositor.window_rules),
            compositor,
            keybinds: reload(Keybinds::SECTION, &self.keybinds),
            appearance: reload(Appearance::SECTION, &self.appearance),
            display: reload(Display::SECTION, &self.display),
            glass: reload(GlassSettings::SECTION, &self.glass),
            lock: reload(Lock::SECTION, &self.lock),
            theme: reload(Theme::SECTION, &self.theme),
            agents: reload(Agents::SECTION, &self.agents),
            visual_context: reload(VisualContext::SECTION, &self.visual_context),
            context_access: load_context_access(),
            input: reload(Input::SECTION, &self.input),
        }
    }

    pub fn output_setting(&self, connector: &str, identity: &str) -> Option<&OutputSetting> {
        self.compositor.output(connector, identity)
    }

    /// Default window opacity, unless a rule says otherwise. `transparency` is
    /// how see-through the user wants windows, so opacity is its complement.
    pub fn opacity_for(&self, rule: &ResolvedRule) -> f32 {
        rule.opacity
            .unwrap_or_else(|| 1.0 - self.appearance.transparency.clamp(0.0, 1.0) as f32)
    }

    /// Corner radius for a window, unless a rule says otherwise.
    pub fn corner_radius_for(&self, rule: &ResolvedRule) -> i32 {
        rule.corner_radius
            .unwrap_or(self.appearance.border_radius)
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config {
            compositor: Compositor {
                outputs: vec![
                    OutputSetting {
                        name: "eDP-1".into(),
                        scale: Some(2.0),
                        ..Default::default()
                    },
                    OutputSetting {
                        name: "Dell U2720Q ABC123".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
            ..Config::default()
        }
    }

    #[test]
    fn an_output_matches_on_its_edid_identity_too() {
        let config = config();

        assert_eq!(
            config
                .output_setting("eDP-1", "Some Panel XYZ")
                .unwrap()
                .scale,
            Some(2.0)
        );
        assert_eq!(
            config
                .output_setting("DP-3", "Dell U2720Q ABC123")
                .unwrap()
                .name,
            "Dell U2720Q ABC123"
        );
        assert!(config.output_setting("DP-3", "Unknown").is_none());
    }

    #[test]
    fn opacity_is_the_complement_of_transparency() {
        let config = Config {
            appearance: Appearance {
                transparency: 0.25,
                ..Default::default()
            },
            ..Config::default()
        };

        assert!((config.opacity_for(&ResolvedRule::default()) - 0.75).abs() < f32::EPSILON);
    }

    #[test]
    fn a_rule_overrides_the_global_defaults() {
        let config = config();
        let rule = ResolvedRule {
            opacity: Some(0.5),
            corner_radius: Some(16),
            ..Default::default()
        };

        assert_eq!(config.opacity_for(&rule), 0.5);
        assert_eq!(config.corner_radius_for(&rule), 16);
    }

    #[test]
    fn corner_radius_falls_back_to_the_global_border_radius() {
        let config = Config {
            appearance: Appearance {
                border_radius: 12,
                ..Default::default()
            },
            ..Config::default()
        };

        assert_eq!(config.corner_radius_for(&ResolvedRule::default()), 12);
    }
}
