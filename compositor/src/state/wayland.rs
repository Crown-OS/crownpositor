use std::{
    collections::HashSet,
    sync::{Arc, RwLock},
};

use anyhow::Context;
use calloop::LoopHandle;
use smithay::{
    input::{Seat, SeatState},
    reexports::{
        wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration_manager::Mode as KdeDefaultMode,
        wayland_server::{
            DisplayHandle,
            protocol::{wl_shm, wl_surface::WlSurface},
        },
    },
    utils::{Clock, Monotonic},
    wayland::{
        alpha_modifier::AlphaModifierState,
        commit_timing::CommitTimingManagerState,
        compositor::CompositorState,
        content_type::ContentTypeState,
        cursor_shape::CursorShapeManagerState,
        dmabuf::DmabufState,
        drm_syncobj::DrmSyncobjState,
        fifo::FifoManagerState,
        fixes::FixesState,
        foreign_toplevel_list::ForeignToplevelListState,
        fractional_scale::FractionalScaleManagerState,
        idle_inhibit::IdleInhibitManagerState,
        idle_notify::IdleNotifierState,
        image_capture_source::{OutputCaptureSourceState, ToplevelCaptureSourceState},
        image_copy_capture::ImageCopyCaptureState,
        input_method::InputMethodManagerState,
        keyboard_shortcuts_inhibit::{KeyboardShortcutsInhibitState, KeyboardShortcutsInhibitor},
        output::OutputManagerState,
        pointer_constraints::PointerConstraintsState,
        pointer_gestures::PointerGesturesState,
        presentation::PresentationState,
        relative_pointer::RelativePointerManagerState,
        security_context::SecurityContextState,
        selection::{
            data_device::DataDeviceState,
            ext_data_control::DataControlState as ExtDataControlState,
            primary_selection::PrimarySelectionState,
            wlr_data_control::DataControlState as WlrDataControlState,
        },
        session_lock::SessionLockManagerState,
        shell::{kde::decoration::KdeDecorationState, xdg::decoration::XdgDecorationState},
        shm::ShmState,
        single_pixel_buffer::SinglePixelBufferState,
        tablet_manager::TabletManagerState,
        text_input::TextInputManagerState,
        viewporter::ViewporterState,
        virtual_keyboard::VirtualKeyboardManagerState,
        xdg_activation::XdgActivationState,
        xdg_foreign::XdgForeignState,
    },
};

use protocols::{
    appmenu::AppmenuState,
    background_effect::{BackgroundEffectState, Capability as BackgroundEffectCapability},
    color_management::ColorManagementState,
    crownos_agent_access::AgentAccessState,
    crownos_agent_cursor::AgentCursorState,
    crownos_agent_workspace::AgentWorkspaceState,
    crownos_android_shell::AndroidShellState,
    crownos_app_icons::{AppIconsState, Launches},
    crownos_background_effects::{
        BackgroundEffectsState as CrownosBackgroundEffectsState,
        Capability as CrownosEffectCapability,
    },
    crownos_capture_privacy::CapturePrivacyState,
    crownos_context::ContextState,
    crownos_guest_seat::GuestSeatState,
    crownos_input::InputState as CrownosInputState,
    crownos_keybind::KeybindState,
    crownos_output_brightness::OutputBrightnessState,
    crownos_output_info::OutputInfoState,
    crownos_plugin_host::PluginHostState,
    crownos_screencast::ScreencastState,
    crownos_secret_input::SecretInputState,
    crownos_surface_animation::SurfaceAnimationState,
    crownos_surface_visibility::SurfaceVisibilityState,
    crownos_virtual_output::VirtualOutputState,
    crownos_window_control::WindowControlState,
    crownos_workspace_mode::WorkspaceModeState,
    ext_workspace::ExtWorkspaceState,
    gamma_control::GammaControlState,
    output_management::OutputManagementState,
    output_power::OutputPowerState,
    tearing_control::TearingControlState,
    wlr_screencopy::ScreencopyState,
    xdg_toplevel_drag::XdgToplevelDragState,
};

use crate::{
    handlers::foreign_toplevel_list::ForeignToplevels,
    input::keyboard::xkb::xkb_config,
    shell::morph::IconOrigin,
    state::{State, agent_access::AgentAccessPolicy},
    utils::{
        client_identity::android_peer,
        id::OutputId,
        privilege::{
            ContextGrants, TrustedExecutables, has_app_key, is_media_engine, is_privileged,
            may_drive_agents, trusted_executables,
        },
        secrets_daemon::is_secrets_daemon,
    },
};
use crownos_config::schema::{Agents, ContextAccess, Input, Scope as GrantScope};
use wayland_server::Client;

/// Fields prefixed with an underscore retain protocol globals for the
/// display lifetime. Their dispatch handlers need no mutable state here.
pub struct WaylandState {
    /// `crownos_agent_access_v1`. Privileged: a grant lets an app hand its
    /// whole UI to an AI agent.
    pub agent_access_state: AgentAccessState,
    /// `crownos_secret_input_v1`, for crownos-secretsd only.
    _secret_input_state: SecretInputState,
    /// Who answers `crownos_agent_access_v1` requests.
    pub agent_access_policy: AgentAccessPolicy,
    /// `crownos_plugin_host_v1`. Privileged: crownplugind's lock scene and
    /// compositor actions.
    pub plugin_host_state: PluginHostState,
    /// The programs `agents.ron` trusts to bind the agent protocols, shared
    /// with their global filters and refreshed when the config changes.
    pub trusted_executables: TrustedExecutables,
    /// `crownos_window_control_v1`. Trusted agent daemon only.
    pub window_control_state: WindowControlState,
    /// `crownos_agent_cursor_v1`. Trusted agent daemon only.
    pub agent_cursor_state: AgentCursorState,
    /// `crownos_agent_workspace_v1`: the manager for the agent daemon, the control for the
    /// shell.
    pub agent_workspace_state: AgentWorkspaceState,
    /// `crownos_guest_seat_v1`. crownlink only.
    pub guest_seat_state: GuestSeatState,
    /// `crownos_context_v1`, scoped per client by `context_access.ron`.
    pub context_state: ContextState,
    /// The grants, shared with the global filters that outlive any one config.
    pub context_grants: ContextGrants,
    /// `crownos_capture_privacy_v1`. Any client: it only hides its own surfaces.
    pub capture_privacy_state: CapturePrivacyState,
    /// `crownos_keybind_v1`. Any client: an application only gets a chord
    /// that the desktop and the user leave free.
    pub keybind_state: KeybindState,
    pub appmenu_state: AppmenuState,
    pub background_effect_state: BackgroundEffectState,
    /// `wp_color_management_v1`. Unprivileged: any client may describe its own
    /// colours, and reading an output's is not sensitive.
    pub color_management_state: ColorManagementState,
    pub compositor_state: CompositorState,
    /// `crownos_background_effects`. The richer, CrownOS-only counterpart of
    /// `ext-background-effect-v1`: parametric shapes, tint, vibrancy, a
    /// refractive rim and a drop shadow, for the shell and the system apps.
    pub crownos_background_effects_state: CrownosBackgroundEffectsState,
    // pub corner_radius_state: CornerRadiusState,
    pub data_device_state: DataDeviceState,
    pub dmabuf_state: DmabufState,
    /// `wp_linux_drm_syncobj_manager_v1`, once the primary GPU is known to
    /// support timeline eventfds.
    pub drm_syncobj_state: Option<DrmSyncobjState>,
    _fifo_manager_state: FifoManagerState,
    _commit_timing_manager_state: CommitTimingManagerState,
    _fractional_scale_state: FractionalScaleManagerState,
    pub keyboard_shortcuts_inhibit_state: KeyboardShortcutsInhibitState,
    _output_state: OutputManagerState,
    /// `zwlr_gamma_control_v1`. Privileged: a client holding it can make the
    /// screen unreadable.
    pub gamma_control_state: GammaControlState,
    /// `zwlr_output_management_v1`. Privileged: it can turn every monitor off.
    pub output_management_state: OutputManagementState,
    /// `zwlr_output_power_management_v1`. Privileged: it can blank the screen.
    pub output_power_state: OutputPowerState,
    /// `zwp_pointer_gestures_v1`. Held only to keep the global alive — the
    /// events themselves go out through the seat's pointer.
    _pointer_gestures_state: PointerGesturesState,
    _pointer_constraints_state: PointerConstraintsState,
    _relative_pointer_state: RelativePointerManagerState,
    _presentation_state: PresentationState,
    pub primary_selection_state: PrimarySelectionState,
    pub ext_data_control_state: ExtDataControlState,
    pub wlr_data_control_state: WlrDataControlState,
    /// `crownos_screencast_v1`. Privileged: it reads every pixel on screen.
    pub screencast_state: ScreencastState,
    /// `ext_foreign_toplevel_list_v1`. Privileged: it names every window of
    /// every application.
    pub foreign_toplevel_list_state: ForeignToplevelListState,
    pub foreign_toplevels: ForeignToplevels,
    /// `ext_workspace_v1`. Privileged: it switches workspaces.
    pub ext_workspace_state: ExtWorkspaceState,
    /// `crownos_workspace_mode_v1`. Privileged: it rearranges every window
    /// on the focused workspace.
    pub workspace_mode_state: WorkspaceModeState,
    /// `crownos_output_info_v1`. Privileged: it names every monitor and says
    /// which shell surfaces go where.
    pub output_info_state: OutputInfoState,
    /// `crownos_output_brightness_v1`. Privileged: it can dim every screen.
    pub output_brightness_state: OutputBrightnessState,
    /// `crownos_virtual_output_v1`. Privileged: it adds outputs windows can
    /// be moved onto, out of the user's sight.
    pub virtual_output_state: VirtualOutputState,
    /// `crownos_input_v1`. Privileged: an injector types into any window and
    /// a capture sees every keystroke.
    pub crownos_input_state: CrownosInputState,
    /// `crownos_app_icons_v1`. Privileged: activating an icon raises another
    /// application's windows.
    pub app_icons_state: AppIconsState,
    /// `crownos_android_shell_v1`. Only the Android runtime sees it: the
    /// hwcomposer through Waydroid's security context, and the daemon.
    pub android_shell_state: AndroidShellState,
    /// Applications just launched from an icon, and where the icon was when
    /// it was tapped: a launcher hides as it launches, taking its icon away
    /// before the window maps.
    pub launches: Launches<Option<(OutputId, IconOrigin)>>,
    /// `crownos_surface_animation_v1`. Unprivileged: a client only animates
    /// its own subsurfaces. The running springs live on the shell.
    _surface_animation_state: SurfaceAnimationState,
    /// `crownos_surface_visibility_v1`. Unprivileged: a client only learns
    /// about surfaces it owns.
    pub surface_visibility_state: SurfaceVisibilityState,
    /// `ext_image_capture_source_v1` sources for outputs and windows, and
    /// `ext_image_copy_capture_v1` to read them. Privileged: they read every
    /// pixel on screen.
    pub output_capture_source_state: OutputCaptureSourceState,
    pub toplevel_capture_source_state: ToplevelCaptureSourceState,
    pub image_copy_capture_state: ImageCopyCaptureState,
    /// `zwlr_screencopy_manager_v1`. Privileged: it reads every pixel on
    /// screen.
    pub screencopy_state: ScreencopyState,
    /// `wp_security_context_v1`. Sandbox engines register a listener per app,
    /// and every client that connects through it loses the privileged globals.
    _security_context_state: SecurityContextState,
    pub seat_state: SeatState<State>,
    pub seat: Seat<State>,
    pub session_lock_manager_state: SessionLockManagerState,
    pub idle_notifier_state: IdleNotifierState<State>,
    _idle_inhibit_manager_state: IdleInhibitManagerState,
    pub idle_inhibiting_surfaces: HashSet<WlSurface>,
    /// Every live `zwp_keyboard_shortcuts_inhibitor`, active only while its
    /// surface holds the keyboard.
    pub shortcuts_inhibitors: Vec<KeyboardShortcutsInhibitor>,
    pub shm_state: ShmState,
    _cursor_shape_manager_state: CursorShapeManagerState,
    // pub wl_drm_state: Option<WlDrmState<Option<DrmNode>>>,
    _viewporter_state: ViewporterState,
    _content_type_state: ContentTypeState,
    _single_pixel_buffer_state: SinglePixelBufferState,
    _alpha_modifier_state: AlphaModifierState,
    pub xdg_activation_state: XdgActivationState,
    _tearing_control_state: TearingControlState,
    _tablet_manager_state: TabletManagerState,
    pub kde_decoration_state: KdeDecorationState,
    _xdg_decoration_state: XdgDecorationState,
    /// `xdg_toplevel_drag_v1`: a window carried along by a drag-and-drop, as
    /// Chromium does with a tab torn out of its strip.
    pub xdg_toplevel_drag_state: XdgToplevelDragState,
    pub xdg_foreign_state: XdgForeignState,
    /// `wl_fixes`: lets a client destroy its `wl_registry`.
    _fixes_state: FixesState,
    /// `zwp_text_input_v3`, the client half of IME. Chromium binds it by
    /// default.
    _text_input_state: TextInputManagerState,
    /// The content purpose of each text input, which smithay does not keep.
    pub text_input_purposes: crate::state::text_input_purposes::TextInputPurposes,
    /// `zwp_input_method_v2`. Privileged: an input method sees every
    /// keystroke while it is active.
    _input_method_state: InputMethodManagerState,
    /// `zwp_virtual_keyboard_v1`, which fcitx5 types its unconsumed keys back
    /// through. Privileged: it types into any window.
    _virtual_keyboard_state: VirtualKeyboardManagerState,
    // pub overlap_notify_state: OverlapNotifyState,
    // pub a11y_state: A11yState,
    // pub dbus_state: DBusState,
    // pub keyboard_layout_state: KeyboardLayoutState,
    pub clock: Clock<Monotonic>,
}

impl WaylandState {
    pub fn try_new(
        display: &DisplayHandle,
        loop_handle: LoopHandle<'static, State>,
        context_access: ContextAccess,
    ) -> anyhow::Result<Self> {
        let clock = Clock::<Monotonic>::new();

        // TODO: take these from the active renderer.
        let shm_formats: Vec<wl_shm::Format> = Vec::new();

        let primary_selection_state = PrimarySelectionState::new::<State>(display);

        // TODO: track seats and their devices as they are hot-plugged.
        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(display, "seat-0");
        let input = crownos_config::load::<Input>(Input::SECTION);
        let xkb = xkb_config(input.swap_caps_and_esc);
        let (rate, delay) = config::repeat_info(&input);
        seat.add_keyboard(xkb, delay, rate)
            .with_context(|| "Failed to add a keyboard to the seat")?;
        seat.add_pointer();

        let agents: Agents = crownos_config::load(Agents::SECTION);
        let trusted: TrustedExecutables = Arc::new(RwLock::new(trusted_executables(
            &agents.trusted_executables,
        )));
        let context_grants: ContextGrants = Arc::new(RwLock::new(context_access));
        let agent_filter = |scope: GrantScope| {
            let trusted = Arc::clone(&trusted);
            let grants = Arc::clone(&context_grants);
            move |client: &Client| may_drive_agents(client, &grants, &trusted, scope)
        };
        let window_control_filter = agent_filter(GrantScope::WaylandWindowControl);
        let agent_cursor_filter = agent_filter(GrantScope::WaylandAgentCursor);
        let agent_workspace_filter = agent_filter(GrantScope::WaylandAgentCursor);

        Ok(Self {
            agent_access_state: AgentAccessState::new::<State, _>(display, is_privileged),
            trusted_executables: trusted,
            window_control_state: WindowControlState::new::<State, _>(
                display,
                window_control_filter,
            ),
            agent_cursor_state: AgentCursorState::new::<State, _>(display, agent_cursor_filter),
            agent_workspace_state: AgentWorkspaceState::new::<State, _, _>(
                display,
                agent_workspace_filter,
                is_privileged,
            ),
            context_grants,
            guest_seat_state: GuestSeatState::new::<State, _>(display, is_media_engine),
            context_state: ContextState::new::<State, _>(display, has_app_key),
            capture_privacy_state: CapturePrivacyState::new::<State>(display),
            keybind_state: KeybindState::new::<State>(display),
            agent_access_policy: AgentAccessPolicy::from_env(),
            _secret_input_state: SecretInputState::new::<State, _>(display, is_secrets_daemon),
            plugin_host_state: PluginHostState::new::<State, _>(display, is_privileged),
            // Everything the renderer can do, which the config then narrows
            // to what it will do — see
            // `State::sync_background_effect_capabilities`. A renderer whose
            // blur shaders fail to compile degrades to drawing windows without
            // the effect rather than withdrawing the capability, which the
            // protocol explicitly allows ("subject to compositor policies").
            appmenu_state: AppmenuState::new::<State>(display),
            background_effect_state: BackgroundEffectState::new::<State>(
                display,
                BackgroundEffectCapability::Blur,
            ),
            color_management_state: ColorManagementState::new::<State, _>(display, |_| true),
            compositor_state: CompositorState::new_v6::<State>(display),
            crownos_background_effects_state: CrownosBackgroundEffectsState::new::<State>(
                display,
                CrownosEffectCapability::all(),
            ),
            data_device_state: DataDeviceState::new::<State>(display),
            // TODO: `create_global` once the render node's formats are known.
            dmabuf_state: DmabufState::new(),
            drm_syncobj_state: None,
            _fifo_manager_state: FifoManagerState::new::<State>(display),
            _commit_timing_manager_state: CommitTimingManagerState::new::<State>(display),
            _fractional_scale_state: FractionalScaleManagerState::new::<State>(display),
            keyboard_shortcuts_inhibit_state: KeyboardShortcutsInhibitState::new::<State>(display),
            _output_state: OutputManagerState::new_with_xdg_output::<State>(display),
            gamma_control_state: GammaControlState::new::<State, _>(display, is_privileged),
            output_management_state: OutputManagementState::new::<State, _>(display, is_privileged),
            output_power_state: OutputPowerState::new::<State, _>(display, is_privileged),
            _pointer_gestures_state: PointerGesturesState::new::<State>(display),
            _pointer_constraints_state: PointerConstraintsState::new::<State>(display),
            _relative_pointer_state: RelativePointerManagerState::new::<State>(display),
            _presentation_state: PresentationState::new::<State>(display, clock.id() as u32),
            ext_data_control_state: ExtDataControlState::new::<State, _>(
                display,
                Some(&primary_selection_state),
                is_privileged,
            ),
            wlr_data_control_state: WlrDataControlState::new::<State, _>(
                display,
                Some(&primary_selection_state),
                is_privileged,
            ),
            primary_selection_state,
            screencast_state: ScreencastState::new::<State, _>(display, is_privileged),
            foreign_toplevel_list_state: ForeignToplevelListState::new_with_filter::<State>(
                display,
                is_privileged,
            ),
            foreign_toplevels: ForeignToplevels::default(),
            ext_workspace_state: ExtWorkspaceState::new::<State, _>(display, is_privileged),
            workspace_mode_state: WorkspaceModeState::new::<State, _>(display, is_privileged),
            output_info_state: OutputInfoState::new::<State, _>(display, is_privileged),
            output_brightness_state: OutputBrightnessState::new::<State, _>(display, is_privileged),
            output_capture_source_state: OutputCaptureSourceState::new_with_filter::<State, _>(
                display,
                is_privileged,
            ),
            toplevel_capture_source_state: ToplevelCaptureSourceState::new_with_filter::<State, _>(
                display,
                is_privileged,
            ),
            image_copy_capture_state: ImageCopyCaptureState::new_with_filter::<State, _>(
                display,
                is_privileged,
            ),
            screencopy_state: ScreencopyState::new::<State, _>(display, is_privileged),
            virtual_output_state: VirtualOutputState::new::<State, _>(display, is_privileged),
            crownos_input_state: CrownosInputState::new::<State, _>(display, is_privileged),
            app_icons_state: AppIconsState::new::<State, _>(display, is_privileged),
            android_shell_state: AndroidShellState::new::<State, _>(display, android_peer),
            launches: Launches::default(),
            _surface_animation_state: SurfaceAnimationState::new::<State>(display),
            surface_visibility_state: SurfaceVisibilityState::new::<State>(display),
            _security_context_state: SecurityContextState::new::<State, _>(display, is_privileged),
            seat_state,
            seat,
            session_lock_manager_state: SessionLockManagerState::new::<State, _>(
                display,
                is_privileged,
            ),
            idle_notifier_state: IdleNotifierState::new(display, loop_handle),
            _idle_inhibit_manager_state: IdleInhibitManagerState::new::<State>(display),
            idle_inhibiting_surfaces: HashSet::new(),
            shortcuts_inhibitors: Vec::new(),
            shm_state: ShmState::new::<State>(display, shm_formats),
            _cursor_shape_manager_state: CursorShapeManagerState::new::<State>(display),
            _viewporter_state: ViewporterState::new::<State>(display),
            _content_type_state: ContentTypeState::new::<State>(display),
            _single_pixel_buffer_state: SinglePixelBufferState::new::<State>(display),
            _alpha_modifier_state: AlphaModifierState::new::<State>(display),
            xdg_activation_state: XdgActivationState::new::<State>(display),
            _tearing_control_state: TearingControlState::new::<State>(display),
            _tablet_manager_state: TabletManagerState::new::<State>(display),
            kde_decoration_state: KdeDecorationState::new::<State>(display, KdeDefaultMode::Server),
            _xdg_decoration_state: XdgDecorationState::new::<State>(display),
            xdg_toplevel_drag_state: XdgToplevelDragState::new::<State>(display),
            xdg_foreign_state: XdgForeignState::new::<State>(display),
            _fixes_state: FixesState::new::<State>(display),
            _text_input_state: TextInputManagerState::new::<State>(display),
            text_input_purposes: Default::default(),
            _input_method_state: InputMethodManagerState::new::<State, _>(display, is_privileged),
            _virtual_keyboard_state: VirtualKeyboardManagerState::new::<State, _>(
                display,
                is_privileged,
            ),
            clock,
        })
    }
}
