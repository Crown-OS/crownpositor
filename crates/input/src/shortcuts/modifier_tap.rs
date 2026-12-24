//! Tells a tap of modifiers alone, such as `Super`, from modifiers held for a
//! key or a click.

use crate::shortcuts::chord::ModMask;

/// The modifiers held since the last time none was, and whether they were used
/// for something else.
#[derive(Debug, Clone, Copy, Default)]
pub struct ModifierTap {
    held: ModMask,
    used: bool,
}

impl ModifierTap {
    /// A key or a pointer button took part, so letting go is not a tap.
    pub fn spoil(&mut self) {
        self.used = true;
    }

    /// Takes the modifiers that are down now. Returns the tapped combination
    /// when the last one came up.
    pub fn update(&mut self, down: ModMask) -> Option<ModMask> {
        if down.is_empty() {
            let tap = std::mem::take(self);
            return (!tap.used && !tap.held.is_empty()).then_some(tap.held);
        }
        if self.held.is_empty() {
            self.used = false;
        }
        self.held = self.held.union(down);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: ModMask = ModMask {
        logo: false,
        ctrl: false,
        alt: false,
        shift: false,
    };
    const SUPER: ModMask = ModMask { logo: true, ..NONE };
    const SUPER_SHIFT: ModMask = ModMask {
        shift: true,
        ..SUPER
    };

    #[test]
    fn a_modifier_alone_is_a_tap() {
        let mut tap = ModifierTap::default();
        assert_eq!(tap.update(SUPER), None);
        assert_eq!(tap.update(NONE), Some(SUPER));
        assert_eq!(tap.update(NONE), None);
    }

    #[test]
    fn a_combination_is_one_tap_in_any_release_order() {
        let mut tap = ModifierTap::default();
        for down in [SUPER, SUPER_SHIFT, SUPER] {
            assert_eq!(tap.update(down), None);
        }
        assert_eq!(tap.update(NONE), Some(SUPER_SHIFT));
    }

    #[test]
    fn a_used_modifier_stays_used_until_all_are_up() {
        let mut tap = ModifierTap::default();
        tap.update(SUPER);
        tap.update(SUPER_SHIFT);
        tap.spoil();
        assert_eq!(tap.update(SUPER), None);
        assert_eq!(
            tap.update(NONE),
            None,
            "Super+Shift+X is not a tap of Super"
        );
        tap.update(SUPER);
        assert_eq!(tap.update(NONE), Some(SUPER), "the next tap is clean");
    }

    #[test]
    fn typing_before_the_modifier_does_not_spoil_it() {
        let mut tap = ModifierTap::default();
        tap.spoil();
        tap.update(NONE);
        tap.spoil();
        tap.update(SUPER);
        assert_eq!(tap.update(NONE), Some(SUPER));
    }
}
