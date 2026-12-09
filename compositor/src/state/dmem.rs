//! The device-memory protection the focused app carries: its cgroup gets
//! the device's whole dmem capacity as its `dmem.low`, so the kernel keeps
//! the app's VRAM resident under pressure instead of evicting it, and the
//! app that had the focus before drops back to no protection. The same
//! marking `plasma-foreground-booster` gives KWin. It reaches an app only
//! when the app runs in a cgroup of its own, which the launcher and the
//! dock arrange by starting apps in systemd scopes.

use std::{fs, path::Path, path::PathBuf};

use smithay::{reexports::wayland_server::Resource, wayland::seat::WaylandFocus};

use crate::{
    handlers::seat::KeyboardFocusTarget,
    state::{BackendState, State},
};

/// The capacity file the kernel's dmem controller exposes at the cgroup
/// root.
const CAPACITY: &str = "/sys/fs/cgroup/dmem.capacity";
/// The cgroup filesystem `/proc/*/cgroup` paths resolve against.
const CGROUPS: &str = "/sys/fs/cgroup";

/// Which cgroup holds the boost, and what a boost grants.
pub(crate) struct Dmem {
    /// The devices and the capacity a boost grants, read once from
    /// `dmem.capacity`.
    capacity: Vec<(String, u64)>,
    /// The cgroup the boost is on, when a focused app's is.
    boosted: Option<PathBuf>,
}

impl Dmem {
    /// Reads the capacity once. A kernel without the dmem controller has no
    /// capacity file, and the boost stays a no-op.
    pub(crate) fn new() -> Self {
        let capacity = parse_capacity(&fs::read_to_string(CAPACITY).unwrap_or_default());
        if capacity.is_empty() {
            tracing::debug!("no dmem controller; the focused app gets no boost");
        }
        Self {
            capacity,
            boosted: None,
        }
    }

    /// Moves the boost to the cgroup `pid` runs in, or drops it when `pid`
    /// is `None`.
    fn focus_changed(&mut self, pid: Option<i32>) {
        if self.capacity.is_empty() {
            return;
        }
        let cgroup = match pid {
            Some(pid) => match cgroup_of(pid, Path::new(CGROUPS)) {
                Some(cgroup) => Some(cgroup),
                // The process died between the focus change and this read;
                // the focus moving on settles the boost.
                None => return,
            },
            None => None,
        };
        if cgroup == self.boosted {
            return;
        }
        if let Some(previous) = self.boosted.take() {
            self.write_low(&previous, false);
        }
        self.boosted = cgroup.filter(|current| self.write_low(current, true));
        if let Some(current) = &self.boosted {
            tracing::debug!(?current, "the focused app's device memory is protected");
        }
    }

    /// Writes every device's capacity to `cgroup`'s `dmem.low`, or zeroes
    /// them back, one write per device the way the kernel takes it. A
    /// cgroup the dmem controller does not reach refuses the write, and
    /// that is fine: there is nothing to protect there. Returns whether
    /// every write stuck.
    fn write_low(&self, cgroup: &Path, boost: bool) -> bool {
        let file = cgroup.join("dmem.low");
        self.capacity.iter().all(|(device, capacity)| {
            let value = if boost { *capacity } else { 0 };
            fs::write(&file, format!("{device} {value}"))
                .inspect_err(|error| {
                    tracing::debug!(?cgroup, %error, "the dmem boost did not stick");
                })
                .is_ok()
        })
    }
}

impl State {
    /// Moves the device-memory boost along with the keyboard focus. Called
    /// from `update_keyboard_focus` with each new focus.
    pub(crate) fn boost_focused(&mut self, target: Option<&KeyboardFocusTarget>) {
        // A nested compositor shares the host's apps and cgroups, and the
        // host decides their boost.
        if !matches!(self.backend, BackendState::Kms(_)) {
            return;
        }
        let pid = match target {
            Some(KeyboardFocusTarget::Window(window)) => window
                .wl_surface()
                .and_then(|surface| surface.client())
                .and_then(|client| client.get_credentials(&self.common.display_handle).ok())
                .map(|credentials| credentials.pid),
            // Layer-shell surfaces, popups and the lock screen only borrow
            // the focus; the boost stays on the app that had it.
            Some(_) => return,
            None => None,
        };
        self.dmem.focus_changed(pid);
    }
}

/// The cgroup `pid` runs in, from the unified hierarchy line of its
/// `/proc` entry, resolved against the cgroup filesystem.
fn cgroup_of(pid: i32, root: &Path) -> Option<PathBuf> {
    let contents = fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let path = cgroup_path_of(&contents)?;
    let cgroup = root.join(path.trim_start_matches('/'));
    cgroup.is_dir().then_some(cgroup)
}

/// The path on the `0::` unified hierarchy line of a `/proc/*/cgroup`.
fn cgroup_path_of(contents: &str) -> Option<&str> {
    contents.lines().find_map(|line| line.strip_prefix("0::"))
}

/// The `<device> <bytes>` pairs of a `dmem.capacity` file.
fn parse_capacity(contents: &str) -> Vec<(String, u64)> {
    contents
        .lines()
        .filter_map(|line| {
            let (device, value) = line.split_once(char::is_whitespace)?;
            Some((device.to_owned(), value.trim().parse().ok()?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_capacity_parses_device_value_pairs() {
        let capacity = parse_capacity("0000:03:00.0 8589934592\n0000:03:00.1 4294967296\n");
        assert_eq!(
            capacity,
            [
                ("0000:03:00.0".to_owned(), 8589934592),
                ("0000:03:00.1".to_owned(), 4294967296),
            ]
        );
    }

    #[test]
    fn a_capacity_line_with_junk_is_skipped() {
        assert!(parse_capacity("garbage\n0000:03:00.0\n").is_empty());
    }

    #[test]
    fn the_cgroup_comes_from_the_unified_hierarchy_line() {
        assert_eq!(
            cgroup_path_of(
                "1:name=systemd:/init\n0::/user.slice/user-1000.slice/app.slice/app-crownos-files-1234-0.scope\n"
            ),
            Some("/user.slice/user-1000.slice/app.slice/app-crownos-files-1234-0.scope"),
        );
        assert_eq!(cgroup_path_of("1:name=systemd:/init\n"), None);
    }

    #[test]
    fn a_dead_pid_has_no_cgroup() {
        assert_eq!(cgroup_of(1 << 22, Path::new(CGROUPS)), None);
    }
}
