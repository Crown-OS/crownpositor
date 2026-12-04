//! Key repeat as `wl_keyboard.repeat_info` wants it.

use crownos_config::schema::Input;

/// Bounds for a hand-edited config: a rate of 0 would tell clients to never
/// repeat (and some divide by it), and an absurd delay makes a held key look
/// dead.
const RATE_RANGE: (i32, i32) = (1, 200);
const DELAY_RANGE_MS: (i32, i32) = (0, 2000);

/// `(rate, delay)` for `wl_keyboard.repeat_info`, from the input settings,
/// clamped to sane bounds.
pub fn repeat_info(input: &Input) -> (i32, i32) {
    (
        i32::from(input.keyboard_repeat_rate).clamp(RATE_RANGE.0, RATE_RANGE.1),
        i32::from(input.keyboard_repeat_delay).clamp(DELAY_RANGE_MS.0, DELAY_RANGE_MS.1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_keep_the_old_hardcoded_repeat() {
        assert_eq!(repeat_info(&Input::default()), (65, 200));
    }

    #[test]
    fn configured_values_pass_through() {
        let input = Input {
            keyboard_repeat_rate: 30,
            keyboard_repeat_delay: 400,
            ..Input::default()
        };
        assert_eq!(repeat_info(&input), (30, 400));
    }

    #[test]
    fn a_zero_rate_is_raised_and_huge_values_are_capped() {
        let input = Input {
            keyboard_repeat_rate: 0,
            keyboard_repeat_delay: u16::MAX,
            ..Input::default()
        };
        assert_eq!(repeat_info(&input), (1, 2000));

        let input = Input {
            keyboard_repeat_rate: u16::MAX,
            ..Input::default()
        };
        assert_eq!(repeat_info(&input).0, 200);
    }
}
