//! The colours of agents. Each live agent workspace has its own, taken from the
//! crownos.org hero and button sweep colours, so the glow stays close to the
//! site's.

pub const COLORS: [u32; 8] = [
    0x2483ff, 0xf32462, 0x00a2ca, 0xfe7b02, 0xff66f4, 0x0076b2, 0xdf004d, 0x82bcff,
];

/// The first colour no agent workspace uses, or the least used one when every colour is taken.
pub fn free_color(used: impl IntoIterator<Item = u32>) -> u32 {
    let mut uses = [0usize; COLORS.len()];
    for color in used {
        if let Some(slot) = COLORS.iter().position(|known| *known == color) {
            uses[slot] += 1;
        }
    }
    let slot = (0..COLORS.len())
        .min_by_key(|slot| uses[*slot])
        .unwrap_or_default();
    COLORS[slot]
}

/// Whether text on `color` is dark: white is hard to read on the light colours.
pub fn wants_dark_ink(color: u32) -> bool {
    let [_, red, green, blue] = color.to_be_bytes();
    let luminance = 0.2126 * f32::from(red) + 0.7152 * f32::from(green) + 0.0722 * f32::from(blue);
    luminance > 160.0
}

pub fn rgba(color: u32, alpha: f32) -> [f32; 4] {
    let [_, red, green, blue] = color.to_be_bytes();
    [
        f32::from(red) / 255.0,
        f32::from(green) / 255.0,
        f32::from(blue) / 255.0,
        alpha,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_agent_gets_its_own_colour() {
        assert_eq!(free_color([]), COLORS[0]);
        assert_eq!(free_color([COLORS[0]]), COLORS[1]);
        assert_eq!(free_color([COLORS[1], COLORS[0]]), COLORS[2]);
        assert_eq!(free_color(COLORS), COLORS[0]);
    }

    #[test]
    fn the_sky_colour_takes_dark_ink() {
        assert!(wants_dark_ink(0x82bcff));
        assert!(!wants_dark_ink(0x2483ff));
        assert!(!wants_dark_ink(0xdf004d));
    }
}
