#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Lid {
    #[default]
    Open,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelChange {
    SwitchOff(String),
    SwitchOn(String),
    Keep,
}

/// What to do with the panel: `lit_panel` is the built-in panel when it is
/// on, `others_on` the number of other monitors that are on.
pub fn decide(
    lid: Lid,
    suppressed: Option<&str>,
    lit_panel: Option<&str>,
    others_on: usize,
) -> PanelChange {
    match (lid, suppressed, lit_panel) {
        (Lid::Closed, None, Some(panel)) if others_on > 0 => {
            PanelChange::SwitchOff(panel.to_owned())
        }
        (Lid::Open, Some(panel), _) => PanelChange::SwitchOn(panel.to_owned()),
        (Lid::Closed, Some(panel), _) if others_on == 0 => PanelChange::SwitchOn(panel.to_owned()),
        _ => PanelChange::Keep,
    }
}
