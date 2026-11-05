//! The binding table: the defaults, the launcher chord, whatever the config
//! lays over them, and lookup from a key event.

use std::collections::HashMap;

use smithay::input::keyboard::{KeysymHandle, ModifiersState};

use config::Keybinds;

use crate::backend::Preference;
use crate::input::shortcuts::{
    action::Action,
    chord::{Chord, ModMask, pressed_chords},
    custom::{self, Override},
    defaults,
};

#[derive(Debug, Default)]
pub struct Bindings {
    keys: HashMap<Chord, Action>,
    /// Modifier-only chords, fired on the release edge.
    mod_only: HashMap<ModMask, Action>,
}

impl Bindings {
    /// The built-in table for a session on `backend`.
    pub fn defaults(backend: Preference) -> Self {
        let mut bindings = Self::default();
        let nested = (backend == Preference::Winit)
            .then(defaults::nested_bindings)
            .into_iter()
            .flatten();
        for (bind, action) in defaults::bindings().chain(nested) {
            bindings.bind(bind.into(), action);
        }
        bindings
    }

    /// The defaults, then `keybinds.launcher`, then the `custom_keybinds` rows
    /// laid over them.
    ///
    /// A row rebinds one chord and leaves every other alone, so adding a
    /// shortcut cannot cost the user their way out of the session. Binding
    /// `none` deletes a chord instead, which hands the key back to whatever has
    /// focus — the only way to reach an application's own `Super+L`.
    pub fn from_keybinds(keybinds: &Keybinds, backend: Preference) -> Self {
        let mut bindings = Self::defaults(backend);

        let launcher = Chord::from(keybinds.launcher);
        if !launcher.is_empty() {
            bindings.bind(launcher, defaults::launcher_action());
        }

        for Override { chord, action } in custom::overrides(&keybinds.custom_keybinds) {
            if chord.is_empty() {
                tracing::debug!(?action, "a keybind with no shortcut binds nothing");
            } else if matches!(action, Action::None) {
                bindings.unbind(chord);
            } else {
                bindings.bind(chord, action);
            }
        }

        bindings
    }

    fn bind(&mut self, chord: Chord, action: Action) {
        if chord.key.is_some() {
            self.keys.insert(chord, action);
        } else {
            self.mod_only.insert(chord.mods, action);
        }
    }

    fn unbind(&mut self, chord: Chord) {
        if chord.key.is_some() {
            self.keys.remove(&chord);
        } else {
            self.mod_only.remove(&chord.mods);
        }
    }

    pub fn lookup(&self, modifiers: &ModifiersState, handle: &KeysymHandle<'_>) -> Option<Action> {
        pressed_chords(modifiers, handle)
            .find_map(|chord| self.keys.get(&chord))
            .cloned()
    }

    /// Whether the desktop acts on `chord` itself.
    pub fn is_bound(&self, chord: Chord) -> bool {
        match chord.key {
            Some(_) => self.keys.contains_key(&chord),
            None => self.mod_only.contains_key(&chord.mods),
        }
    }

    pub fn lookup_mod_only(&self, mods: ModMask) -> Option<Action> {
        self.mod_only.get(&mods).cloned()
    }
}

#[cfg(test)]
mod tests {
    use config::Binding;
    use crownos_config::Keybind;

    use super::*;
    use crate::input::shortcuts::action::{Direction, Lid, WorkspaceRef};

    fn keybind(written: &str) -> Keybind {
        written
            .parse()
            .unwrap_or_else(|err| panic!("`{written}`: {err}"))
    }

    fn chord(written: &str) -> Chord {
        keybind(written).into()
    }

    fn row(keys: &str, action: &str) -> Binding {
        Binding {
            keys: keys.to_owned(),
            action: action.to_owned(),
        }
    }

    fn with_launcher(launcher: &str, custom: &[Binding]) -> Bindings {
        Bindings::from_keybinds(
            &Keybinds {
                launcher: keybind(launcher),
                custom_keybinds: custom.to_vec(),
                ..Keybinds::default()
            },
            Preference::Kms,
        )
    }

    fn with_custom(custom: &[Binding]) -> Bindings {
        with_launcher("Super+Space", custom)
    }

    fn launcher_toggle() -> Option<Action> {
        Some(Action::Spawn(vec![
            "crownlauncher".to_owned(),
            "toggle".to_owned(),
        ]))
    }

    fn bound(bindings: &Bindings, keys: &str) -> Option<Action> {
        bindings.keys.get(&chord(keys)).cloned()
    }

    #[test]
    fn the_defaults_cover_every_core_operation() {
        let bindings = Bindings::defaults(Preference::Kms);
        let has = |predicate: fn(&Action) -> bool| bindings.keys.values().any(predicate);

        assert!(has(|a| matches!(a, Action::Quit)), "no way to quit");
        assert!(has(|a| matches!(a, Action::CloseWindow)));
        assert!(has(|a| matches!(a, Action::Spawn(_))));
        assert!(has(|a| matches!(a, Action::Focus(_))));
        assert!(has(|a| matches!(a, Action::MoveWindow(_))));
        assert!(has(|a| matches!(a, Action::Workspace(_))));
        assert!(has(|a| matches!(a, Action::MoveWindowToWorkspace { .. })));
        assert!(has(|a| matches!(a, Action::ToggleFloating)));
        assert!(has(|a| matches!(a, Action::ToggleFullscreen)));
        assert!(has(|a| matches!(a, Action::ToggleMaximize)));
        assert!(has(|a| matches!(a, Action::ToggleWorkspaceMode)));
        assert!(has(|a| matches!(a, Action::SnapWindow(_))));
        assert!(has(|a| matches!(a, Action::ResizeSplit(_))));
        assert!(has(|a| matches!(a, Action::PromoteDemote)));
        assert!(has(|a| matches!(a, Action::AndroidBack)));
    }

    #[test]
    fn all_four_focus_directions_are_bound() {
        let bindings = Bindings::defaults(Preference::Kms);

        for direction in [
            Direction::Left,
            Direction::Right,
            Direction::Up,
            Direction::Down,
        ] {
            assert!(
                bindings
                    .keys
                    .values()
                    .any(|a| *a == Action::Focus(direction)),
                "{direction:?} is not bound"
            );
        }
    }

    #[test]
    fn defaults_bind_a_way_out() {
        assert_eq!(
            bound(&Bindings::defaults(Preference::Kms), "Super+Shift+E"),
            Some(Action::Quit),
            "a fresh install must have a quit binding"
        );
    }

    #[test]
    fn alt_tab_raises_the_window_switcher_both_ways() {
        let bindings = Bindings::defaults(Preference::Kms);
        assert_eq!(bound(&bindings, "Alt+Tab"), Some(Action::WindowControlNext));
        assert_eq!(
            bound(&bindings, "Alt+Shift+Tab"),
            Some(Action::WindowControlPrevious)
        );
    }

    /// A digit reaches the workspace it is written on, not the one after it.
    #[test]
    fn the_workspace_digits_line_up_with_their_index() {
        let bindings = Bindings::defaults(Preference::Kms);

        assert_eq!(
            bound(&bindings, "Super+1"),
            Some(Action::Workspace(WorkspaceRef::Index(0)))
        );
        assert_eq!(
            bound(&bindings, "Super+Shift+5"),
            Some(Action::MoveWindowToWorkspace {
                target: WorkspaceRef::Index(4),
                follow: true,
            })
        );
    }

    #[test]
    fn only_a_nested_session_can_unplug_outputs() {
        assert_eq!(
            bound(&Bindings::defaults(Preference::Winit), "Super+Shift+F1"),
            Some(Action::NestedDisconnect(1))
        );
        assert_eq!(
            bound(&Bindings::defaults(Preference::Kms), "Super+Shift+F1"),
            None
        );
        assert_eq!(
            bound(&Bindings::defaults(Preference::Winit), "Super+Shift+F5"),
            Some(Action::NestedLid(Lid::Closed))
        );
        assert_eq!(
            bound(&Bindings::defaults(Preference::Kms), "Super+Shift+F6"),
            None
        );
    }

    /// Two defaults on one chord would let the later row win silently.
    #[test]
    fn no_default_chord_is_bound_twice() {
        let bindings = Bindings::defaults(Preference::Winit);

        assert_eq!(
            defaults::bindings().count() + defaults::nested_bindings().count(),
            bindings.keys.len() + bindings.mod_only.len()
        );
    }

    #[test]
    fn an_empty_config_leaves_the_defaults_alone() {
        assert_eq!(
            bound(&with_custom(&[]), "Super+Q"),
            Some(Action::CloseWindow)
        );
    }

    #[test]
    fn super_alt_l_locks_the_screen() {
        assert_eq!(
            bound(&Bindings::defaults(Preference::Kms), "Super+Alt+L"),
            Some(Action::Lock)
        );
    }

    #[test]
    fn a_custom_row_adds_without_costing_a_default() {
        let bindings = with_custom(&[row("Super+B", "spawn firefox")]);

        assert_eq!(
            bound(&bindings, "Super+B"),
            Some(Action::Spawn(vec!["firefox".to_owned()]))
        );
        assert_eq!(
            bound(&bindings, "Super+Shift+E"),
            Some(Action::Quit),
            "one custom row must not discard the built-in table"
        );
    }

    #[test]
    fn a_custom_row_replaces_the_default_on_the_same_chord() {
        let bindings = with_custom(&[row("Super+Enter", "spawn alacritty")]);

        assert_eq!(
            bound(&bindings, "Super+Enter"),
            Some(Action::Spawn(vec!["alacritty".to_owned()]))
        );
    }

    /// Deleted rather than bound to a no-op, so the key reaches the client.
    #[test]
    fn binding_none_gives_the_chord_back_to_the_client() {
        let bindings = with_custom(&[row("Super+L", "none")]);

        assert_eq!(bound(&bindings, "Super+L"), None);
        assert_eq!(
            bound(&bindings, "Super+H"),
            Some(Action::Focus(Direction::Left)),
            "unbinding one chord must not touch its neighbours"
        );
    }

    #[test]
    fn a_modifier_only_row_fires_on_its_own_mask() {
        let bindings = with_custom(&[row("Super+Ctrl", "spawn crownlauncher")]);

        assert_eq!(
            bindings.lookup_mod_only(chord("Super+Ctrl").mods),
            Some(Action::Spawn(vec!["crownlauncher".to_owned()]))
        );
        assert_eq!(bindings.lookup_mod_only(chord("Super+Alt").mods), None);
    }

    #[test]
    fn a_row_with_no_shortcut_is_ignored() {
        let bindings = with_custom(&[row("None", "quit")]);

        assert_eq!(
            bound(&bindings, "Super+Shift+E"),
            Some(Action::Quit),
            "an unbound row says nothing about the rest of the table"
        );
    }

    #[test]
    fn the_last_row_on_a_chord_wins() {
        let bindings = with_custom(&[
            row("Super+B", "spawn firefox"),
            row("Super+B", "spawn chromium"),
        ]);

        assert_eq!(
            bound(&bindings, "Super+B"),
            Some(Action::Spawn(vec!["chromium".to_owned()]))
        );
    }

    #[test]
    fn the_launcher_chord_toggles_the_launcher() {
        assert_eq!(bound(&with_custom(&[]), "Super+Space"), launcher_toggle());
    }

    #[test]
    fn a_new_launcher_chord_moves_the_toggle() {
        let bindings = with_launcher("Super+A", &[]);

        assert_eq!(bound(&bindings, "Super+A"), launcher_toggle());
        assert_eq!(bound(&bindings, "Super+Space"), None);
    }

    #[test]
    fn a_launcher_chord_of_none_binds_nothing() {
        let bindings = with_launcher("None", &[]);

        assert_eq!(bound(&bindings, "Super+Space"), None);
        assert!(
            !bindings
                .keys
                .values()
                .any(|action| Some(action) == launcher_toggle().as_ref()),
            "no chord may toggle the launcher"
        );
    }

    #[test]
    fn a_modifier_only_launcher_chord_fires_on_its_own_mask() {
        let bindings = with_launcher("Super", &[]);

        assert_eq!(
            bindings.lookup_mod_only(chord("Super").mods),
            launcher_toggle()
        );
    }

    #[test]
    fn a_custom_row_on_the_launcher_chord_wins() {
        let bindings = with_custom(&[row("Super+Space", "spawn rofi -show drun")]);

        assert_eq!(
            bound(&bindings, "Super+Space"),
            Some(Action::Spawn(vec![
                "rofi".to_owned(),
                "-show".to_owned(),
                "drun".to_owned(),
            ]))
        );
    }

    #[test]
    fn a_custom_none_row_unbinds_the_launcher_chord() {
        assert_eq!(
            bound(&with_custom(&[row("Super+Space", "none")]), "Super+Space"),
            None
        );
    }

    #[test]
    fn the_launcher_chord_replaces_a_default_on_the_same_chord() {
        assert_eq!(
            bound(&with_launcher("Super+Q", &[]), "Super+Q"),
            launcher_toggle()
        );
    }
}
