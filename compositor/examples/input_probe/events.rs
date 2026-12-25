use crownos_protocols::input::v1::client::{
    crownos_input_capture_v1::{self, CrownosInputCaptureV1},
    crownos_input_injector_v1::CrownosInputInjectorV1,
    crownos_input_manager_v1::CrownosInputManagerV1,
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop,
    globals::GlobalListContents,
    protocol::{
        wl_buffer::WlBuffer,
        wl_compositor::WlCompositor,
        wl_keyboard::{self, WlKeyboard},
        wl_output::{self, WlOutput},
        wl_pointer::{self, WlPointer},
        wl_registry::{self, WlRegistry},
        wl_seat::WlSeat,
        wl_shm::WlShm,
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::{
    ext::session_lock::v1::client::{
        ext_session_lock_manager_v1::ExtSessionLockManagerV1,
        ext_session_lock_surface_v1::{self, ExtSessionLockSurfaceV1},
        ext_session_lock_v1::{self, ExtSessionLockV1},
    },
    wp::pointer_constraints::zv1::client::{
        zwp_locked_pointer_v1::{self, ZwpLockedPointerV1},
        zwp_pointer_constraints_v1::ZwpPointerConstraintsV1,
    },
    xdg::shell::client::{
        xdg_popup::{self, XdgPopup},
        xdg_positioner::XdgPositioner,
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::{self, XdgToplevel},
        xdg_wm_base::{self, XdgWmBase},
    },
};

use crate::{Probe, say};

/// One `Dispatch` per interface, with its event handler as a closure body.
macro_rules! on_event {
    ($interface:ty, $data:ty, |$probe:ident, $proxy:ident, $event:ident, $user:ident, $handle:ident| $body:block) => {
        impl Dispatch<$interface, $data> for Probe {
            fn event(
                $probe: &mut Self,
                $proxy: &$interface,
                $event: <$interface as Proxy>::Event,
                $user: &$data,
                _: &Connection,
                $handle: &QueueHandle<Self>,
            ) $body
        }
    };
}

fn state_of<T: std::fmt::Debug>(state: WEnum<T>) -> String {
    match state {
        WEnum::Value(state) => format!("{state:?}").to_lowercase(),
        WEnum::Unknown(raw) => raw.to_string(),
    }
}

impl Probe {
    fn draw_or_say(&self, index: usize, handle: &QueueHandle<Self>) {
        if let Err(error) = self.draw(index, handle) {
            say(&format!("error {error:#}"));
        }
    }
}

on_event!(WlPointer, (), |probe, _pointer, event, _data, _handle| {
    match event {
        wl_pointer::Event::Enter {
            serial, surface, ..
        } => {
            probe.last_serial = serial;
            say(&format!("pointer enter {}", probe.name_of(&surface)));
        }
        wl_pointer::Event::Leave { surface, .. } => {
            say(&format!("pointer leave {}", probe.name_of(&surface)));
        }
        wl_pointer::Event::Motion {
            surface_x,
            surface_y,
            ..
        } => say(&format!("pointer motion {surface_x:.0} {surface_y:.0}")),
        wl_pointer::Event::Button {
            serial,
            button,
            state,
            ..
        } => {
            probe.last_serial = serial;
            say(&format!("pointer button {button} {}", state_of(state)));
        }
        _ => {}
    }
});

on_event!(WlKeyboard, (), |probe, _keyboard, event, _data, _handle| {
    match event {
        wl_keyboard::Event::Enter { surface, keys, .. } => {
            let keys: Vec<u32> = keys
                .as_chunks()
                .0
                .iter()
                .map(|key| u32::from_ne_bytes(*key))
                .collect();
            say(&format!(
                "keyboard enter {} {keys:?}",
                probe.name_of(&surface)
            ));
        }
        wl_keyboard::Event::Key { key, state, .. } => {
            say(&format!("key {key} {}", state_of(state)));
        }
        wl_keyboard::Event::Modifiers {
            mods_depressed,
            mods_locked,
            ..
        } => say(&format!(
            "modifiers held={mods_depressed} locked={mods_locked}"
        )),
        _ => {}
    }
});

on_event!(WlOutput, (), |probe, _output, event, _data, _handle| {
    match event {
        wl_output::Event::Mode { width, height, .. } => probe.output_size = (width, height),
        wl_output::Event::Scale { factor } => probe.output_scale = factor.max(1),
        _ => {}
    }
});

on_event!(XdgWmBase, (), |_probe, shell, event, _data, _handle| {
    if let xdg_wm_base::Event::Ping { serial } = event {
        shell.pong(serial);
    }
});

on_event!(XdgSurface, usize, |probe, surface, event, index, handle| {
    if let xdg_surface::Event::Configure { serial } = event {
        surface.ack_configure(serial);
        probe.draw_or_say(*index, handle);
    }
});

on_event!(XdgToplevel, usize, |probe,
                               _toplevel,
                               event,
                               index,
                               _handle| {
    if let xdg_toplevel::Event::Configure {
        width,
        height,
        states,
    } = event
    {
        let maximized = states
            .as_chunks()
            .0
            .iter()
            .any(|state| u32::from_ne_bytes(*state) == xdg_toplevel::State::Maximized as u32);
        say(&format!(
            "configure {index} {width}x{height} maximized={maximized}"
        ));
        if width > 0
            && height > 0
            && let Some(mapped) = probe.surfaces.get_mut(*index)
        {
            mapped.size = (width, height);
        }
    }
});

on_event!(XdgPopup, usize, |_probe, _popup, event, index, _handle| {
    if let xdg_popup::Event::PopupDone = event {
        say(&format!("menu done {index}"));
    }
});

on_event!(
    ZwpLockedPointerV1,
    usize,
    |_probe, _lock, event, window, _handle| {
        match event {
            zwp_locked_pointer_v1::Event::Locked => say(&format!("pointer locked {window}")),
            zwp_locked_pointer_v1::Event::Unlocked => say(&format!("pointer unlocked {window}")),
            _ => {}
        }
    }
);

on_event!(
    ExtSessionLockV1,
    (),
    |_probe, _lock, event, _data, _handle| {
        match event {
            ext_session_lock_v1::Event::Locked => say("session locked"),
            ext_session_lock_v1::Event::Finished => say("session lock refused"),
            _ => {}
        }
    }
);

on_event!(
    ExtSessionLockSurfaceV1,
    usize,
    |probe, lock_surface, event, index, handle| {
        if let ext_session_lock_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            lock_surface.ack_configure(serial);
            if let (Some(mapped), Ok(width), Ok(height)) = (
                probe.surfaces.get_mut(*index),
                i32::try_from(width),
                i32::try_from(height),
            ) {
                mapped.size = (width, height);
            }
            probe.draw_or_say(*index, handle);
        }
    }
);

on_event!(
    CrownosInputCaptureV1,
    (),
    |_probe, _capture, event, _data, _handle| {
        if let crownos_input_capture_v1::Event::Entered { .. } = event {
            say("capture entered");
        }
    }
);

impl Dispatch<WlRegistry, GlobalListContents> for Probe {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Probe: ignore WlCompositor);
delegate_noop!(Probe: ignore WlShm);
delegate_noop!(Probe: ignore WlShmPool);
delegate_noop!(Probe: ignore WlBuffer);
delegate_noop!(Probe: ignore WlSurface);
delegate_noop!(Probe: ignore WlSeat);
delegate_noop!(Probe: ignore XdgPositioner);
delegate_noop!(Probe: ignore ZwpPointerConstraintsV1);
delegate_noop!(Probe: ignore ExtSessionLockManagerV1);
delegate_noop!(Probe: ignore CrownosInputManagerV1);
delegate_noop!(Probe: ignore CrownosInputInjectorV1);
