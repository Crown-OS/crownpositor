//! Wayland protocols smithay does not ship (yet).
//!
//! Each module here is written the way smithay writes its own: a state type
//! whose `Dispatch` impls are generic over the compositor data `D`, so the
//! protocol logic stays decoupled from the compositor entirely — the
//! compositor owns the delegation glue, and its renderer only ever sees the
//! cached state left behind on surfaces.
//!
//! That decoupling is why these live in their own crate: nothing in here may
//! reach back into the compositor, and the crate boundary is what enforces it.

pub mod appmenu;
pub mod background_effect;
pub mod color_management;
pub mod crownos_agent_access;
pub mod crownos_agent_cursor;
pub mod crownos_agent_workspace;
pub mod crownos_android_shell;
pub mod crownos_app_icons;
pub mod crownos_background_effects;
pub mod crownos_capture_privacy;
pub mod crownos_context;
pub mod crownos_guest_seat;
pub mod crownos_input;
pub mod crownos_keybind;
pub mod crownos_output_brightness;
pub mod crownos_output_info;
pub mod crownos_plugin_host;
pub mod crownos_screencast;
pub mod crownos_secret_input;
pub mod crownos_surface_animation;
pub mod crownos_surface_visibility;
pub mod crownos_virtual_output;
pub mod crownos_window_control;
pub mod crownos_workspace_mode;
pub mod ext_workspace;
pub mod gamma_control;
pub mod output_management;
pub mod output_power;
pub mod region;
pub mod tearing_control;
pub mod wlr_screencopy;
pub mod xdg_toplevel_drag;
