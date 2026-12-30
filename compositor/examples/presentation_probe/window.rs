//! The probe's one window.

use std::{io::Write, os::fd::AsFd, time::Duration};

use anyhow::Context;
use rustix::time::{ClockId, clock_gettime};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, delegate_noop,
    globals::{GlobalList, GlobalListContents},
    protocol::{
        wl_buffer::WlBuffer,
        wl_callback::{self, WlCallback},
        wl_compositor::WlCompositor,
        wl_registry,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::{
    wp::{
        commit_timing::v1::client::{
            wp_commit_timer_v1::WpCommitTimerV1,
            wp_commit_timing_manager_v1::WpCommitTimingManagerV1,
        },
        presentation_time::client::{
            wp_presentation::WpPresentation,
            wp_presentation_feedback::{self, WpPresentationFeedback},
        },
    },
    xdg::shell::client::{
        xdg_surface::{self, XdgSurface},
        xdg_toplevel::{self, XdgToplevel},
        xdg_wm_base::{self, XdgWmBase},
    },
};

const DEFAULT_SIZE: (i32, i32) = (480, 320);
const BYTES_PER_PIXEL: i32 = 4;
/// Longer than the animation that opens a window.
const SETTLE: Duration = Duration::from_secs(2);

pub struct Window {
    surface: WlSurface,
    shm: WlShm,
    presentation: WpPresentation,
    size: (i32, i32),
    frame: u64,
    animate: bool,
}

/// The number of the frame that an event belongs to.
struct Frame(u64);

impl Window {
    pub fn open(
        globals: &GlobalList,
        handle: &QueueHandle<Self>,
        app_id: &str,
        animate: bool,
    ) -> anyhow::Result<Self> {
        let compositor: WlCompositor = globals.bind(handle, 4..=6, ())?;
        let wm_base: XdgWmBase = globals.bind(handle, 1..=6, ())?;
        let surface = compositor.create_surface(handle, ());
        let toplevel = wm_base
            .get_xdg_surface(&surface, handle, ())
            .get_toplevel(handle, ());
        toplevel.set_app_id(app_id.to_owned());
        toplevel.set_title(app_id.to_owned());
        surface.commit();
        Ok(Self {
            surface,
            shm: globals.bind(handle, 1..=1, ())?,
            presentation: globals
                .bind(handle, 1..=2, ())
                .context("the compositor does not offer wp_presentation")?,
            size: DEFAULT_SIZE,
            frame: 0,
            animate,
        })
    }

    /// Waits until the window is open and still.
    pub fn settle(&mut self, queue: &mut EventQueue<Self>) -> anyhow::Result<()> {
        while self.frame == 0 {
            queue.blocking_dispatch(self)?;
        }
        std::thread::sleep(SETTLE);
        queue.roundtrip(self)?;
        Ok(())
    }

    /// Sends one frame that must not be shown until `delay` from now.
    pub fn draw_after(
        &mut self,
        globals: &GlobalList,
        handle: &QueueHandle<Self>,
        delay: Duration,
    ) -> anyhow::Result<()> {
        let manager: WpCommitTimingManagerV1 = globals
            .bind(handle, 1..=1, ())
            .context("the compositor does not offer wp_commit_timing_manager_v1")?;
        let timer = manager.get_timer(&self.surface, handle, ());
        let target = now() + delay;
        let seconds = target.as_secs();
        timer.set_timestamp(
            (seconds >> 32) as u32,
            seconds as u32,
            target.subsec_nanos(),
        );
        println!("target {} {}", self.frame + 1, target.as_micros());
        self.commit(handle);
        Ok(())
    }

    fn attach_new_buffer(&self, handle: &QueueHandle<Self>) -> anyhow::Result<()> {
        let (width, height) = self.size;
        let stride = width * BYTES_PER_PIXEL;
        let mut file = tempfile::tempfile()?;
        file.write_all(&vec![0xa0; (stride * height) as usize])?;
        let pool = self
            .shm
            .create_pool(file.as_fd(), stride * height, handle, ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            stride,
            wl_shm::Format::Xrgb8888,
            handle,
            (),
        );
        pool.destroy();
        self.surface.attach(Some(&buffer), 0, 0);
        Ok(())
    }

    /// Sends the next frame: a small part of the window is damaged, and both
    /// the callback and the presentation feedback are asked for.
    fn commit(&mut self, handle: &QueueHandle<Self>) {
        self.frame += 1;
        self.surface.damage_buffer(0, 0, 32, 32);
        self.surface.frame(handle, Frame(self.frame));
        self.presentation
            .feedback(&self.surface, handle, Frame(self.frame));
        self.surface.commit();
        println!("commit {} {}", self.frame, now().as_micros());
    }
}

fn now() -> Duration {
    let time = clock_gettime(ClockId::Monotonic);
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

impl Dispatch<XdgSurface, ()> for Window {
    fn event(
        window: &mut Self,
        xdg_surface: &XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            if let Err(error) = window.attach_new_buffer(handle) {
                eprintln!("cannot draw: {error:#}");
                return;
            }
            if window.frame == 0 {
                window.commit(handle);
            } else {
                window.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
                window.surface.commit();
            }
        }
    }
}

impl Dispatch<XdgToplevel, ()> for Window {
    fn event(
        window: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event
            && width > 0
            && height > 0
        {
            window.size = (width, height);
        }
    }
}

impl Dispatch<WlCallback, Frame> for Window {
    fn event(
        window: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        frame: &Frame,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            println!("callback {} {}", frame.0, now().as_micros());
            if window.animate {
                window.commit(handle);
            }
        }
    }
}

impl Dispatch<WpPresentationFeedback, Frame> for Window {
    fn event(
        _: &mut Self,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        frame: &Frame,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wp_presentation_feedback::Event::Presented {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
                refresh,
                ..
            } => {
                let seconds = u64::from(tv_sec_hi) << 32 | u64::from(tv_sec_lo);
                let shown = Duration::new(seconds, tv_nsec);
                println!("presented {} {} {refresh}", frame.0, shown.as_micros());
            }
            wp_presentation_feedback::Event::Discarded => {
                println!("discarded {} {}", frame.0, now().as_micros());
            }
            _ => {}
        }
    }
}

impl Dispatch<XdgWmBase, ()> for Window {
    fn event(
        _: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Window {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Window: ignore WlCompositor);
delegate_noop!(Window: ignore WlShm);
delegate_noop!(Window: ignore WlShmPool);
delegate_noop!(Window: ignore WlBuffer);
delegate_noop!(Window: ignore WlSurface);
delegate_noop!(Window: ignore WpPresentation);
delegate_noop!(Window: ignore WpCommitTimingManagerV1);
delegate_noop!(Window: ignore WpCommitTimerV1);
