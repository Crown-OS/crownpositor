pub mod edid;
use smithay::{
    output::Mode,
    utils::{Logical, Physical, Point, Rectangle, Size},
};
pub const REFRESH_RATE: i32 = 60_000;
const MAX_VIEWPORTS: usize = 4;
const COUNT_VARIABLE: &str = "CROWN_NESTED_OUTPUTS";
const NAMES_VARIABLE: &str = "CROWN_NESTED_NAMES";
const SINGLE_NAME: &str = "winit";

/// The viewport names the environment asks for.
pub fn viewport_names() -> Vec<String> {
    let count = parse_count(std::env::var(COUNT_VARIABLE).ok().as_deref());
    parse_names(std::env::var(NAMES_VARIABLE).ok().as_deref(), count)
        .unwrap_or_else(|| default_names(count))
}

fn parse_count(value: Option<&str>) -> usize {
    let Some(value) = value else {
        return 1;
    };
    match value.trim().parse() {
        Ok(count) if (1..=MAX_VIEWPORTS).contains(&count) => count,
        _ => {
            tracing::warn!(
                value,
                "{COUNT_VARIABLE} must be 1 to {MAX_VIEWPORTS}, using 1"
            );
            1
        }
    }
}

fn parse_names(value: Option<&str>, count: usize) -> Option<Vec<String>> {
    let names: Vec<String> = value?
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    let mut unique = names.clone();
    unique.sort();
    unique.dedup();
    if names.len() == count && unique.len() == count {
        return Some(names);
    }
    tracing::warn!(
        value,
        count,
        "{NAMES_VARIABLE} must name each nested output once, ignoring it"
    );
    None
}

fn default_names(count: usize) -> Vec<String> {
    match count {
        1 => vec![SINGLE_NAME.to_owned()],
        _ => (1..=count)
            .map(|number| format!("{SINGLE_NAME}-{number}"))
            .collect(),
    }
}

/// Side-by-side slices of the window, as even as whole pixels allow.
pub fn split_window(size: Size<i32, Physical>, count: usize) -> Vec<Rectangle<i32, Physical>> {
    let Ok(parts) = i32::try_from(count.max(1)) else {
        return vec![Rectangle::from_size(size)];
    };
    (0..parts)
        .map(|index| {
            let left = size.w * index / parts;
            let right = size.w * (index + 1) / parts;
            Rectangle::new((left, 0).into(), (right - left, size.h).into())
        })
        .collect()
}

pub fn window_to_layout(
    window_point: Point<f64, Physical>,
    rect: Rectangle<i32, Physical>,
    origin: Point<i32, Logical>,
    scale: f64,
) -> Option<Point<f64, Logical>> {
    let rect = rect.to_f64();
    if !rect.contains(window_point) {
        return None;
    }
    Some(origin.to_f64() + (window_point - rect.loc).to_logical(scale))
}

pub fn mode_of(size: Size<i32, Physical>) -> Mode {
    Mode {
        size,
        refresh: REFRESH_RATE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_or_bad_count_means_one_viewport() {
        assert_eq!(parse_count(None), 1);
        for bad in ["0", "5", "two", ""] {
            assert_eq!(parse_count(Some(bad)), 1, "{bad:?}");
        }
        assert_eq!(parse_count(Some("3")), 3);
    }

    #[test]
    fn one_viewport_keeps_the_old_name() {
        assert_eq!(default_names(1), ["winit"]);
        assert_eq!(default_names(2), ["winit-1", "winit-2"]);
    }

    #[test]
    fn names_must_match_the_count_and_differ() {
        assert_eq!(
            parse_names(Some("eDP-1, HDMI-A-1"), 2),
            Some(vec!["eDP-1".to_owned(), "HDMI-A-1".to_owned()])
        );
        assert_eq!(parse_names(Some("eDP-1"), 2), None);
        assert_eq!(parse_names(Some("DP-1,DP-1"), 2), None);
        assert_eq!(parse_names(None, 2), None);
    }

    #[test]
    fn the_split_covers_the_window_without_gaps() {
        let rects = split_window((1001, 600).into(), 3);
        assert_eq!(rects.len(), 3);
        assert_eq!(rects[0].loc, (0, 0).into());
        for pair in rects.windows(2) {
            assert_eq!(pair[0].loc.x + pair[0].size.w, pair[1].loc.x);
        }
        assert_eq!(rects[2].loc.x + rects[2].size.w, 1001);
        assert!(rects.iter().all(|rect| rect.size.h == 600));
    }

    #[test]
    fn a_window_point_maps_through_its_viewport() {
        let rect = Rectangle::new((500, 0).into(), (500, 400).into());
        let origin = Point::from((250, 0));
        assert_eq!(
            window_to_layout((700.0, 100.0).into(), rect, origin, 2.0),
            Some((350.0, 50.0).into())
        );
        assert_eq!(
            window_to_layout((499.0, 100.0).into(), rect, origin, 2.0),
            None
        );
    }
}
