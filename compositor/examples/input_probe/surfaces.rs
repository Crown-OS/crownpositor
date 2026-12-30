use std::{fs::File, os::fd::AsFd as _};

use anyhow::Context;
use wayland_client::{
    QueueHandle,
    protocol::{wl_shm::Format, wl_surface::WlSurface},
};
use wayland_protocols::{
    ext::session_lock::v1::client::ext_session_lock_v1::ExtSessionLockV1,
    xdg::shell::client::{
        xdg_positioner::Gravity, xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel,
    },
};

use crate::Probe;

const MENU_SIZE: (i32, i32) = (150, 150);
const BYTES_PER_PIXEL: i32 = 4;

pub struct Mapped {
    pub surface: WlSurface,
    /// `None` for the lock surface.
    pub shell_surface: Option<XdgSurface>,
    /// `None` for a menu and the lock surface.
    pub toplevel: Option<XdgToplevel>,
    pub size: (i32, i32),
}

impl Probe {
    pub fn surface(&self, index: usize) -> anyhow::Result<&Mapped> {
        self.surfaces
            .get(index)
            .with_context(|| format!("no surface {index}"))
    }

    pub fn map_window(&mut self, size: (i32, i32), handle: &QueueHandle<Self>) {
        let index = self.surfaces.len();
        let surface = self.compositor.create_surface(handle, ());
        let shell_surface = self.shell.get_xdg_surface(&surface, handle, index);
        let toplevel = shell_surface.get_toplevel(handle, index);
        surface.commit();
        self.surfaces.push(Mapped {
            surface,
            shell_surface: Some(shell_surface),
            toplevel: Some(toplevel),
            size,
        });
    }

    pub fn map_menu(&mut self, parent: usize, handle: &QueueHandle<Self>) -> anyhow::Result<()> {
        let index = self.surfaces.len();
        let surface = self.compositor.create_surface(handle, ());
        let shell_surface = self.shell.get_xdg_surface(&surface, handle, index);
        let positioner = self.shell.create_positioner(handle, ());
        positioner.set_size(MENU_SIZE.0, MENU_SIZE.1);
        positioner.set_anchor_rect(40, 40, 1, 1);
        positioner.set_gravity(Gravity::BottomRight);
        let parent = self.surface(parent)?.shell_surface.as_ref();
        shell_surface
            .get_popup(parent, &positioner, handle, index)
            .grab(&self.seat, self.last_serial);
        surface.commit();
        self.surfaces.push(Mapped {
            surface,
            shell_surface: Some(shell_surface),
            toplevel: None,
            size: MENU_SIZE,
        });
        Ok(())
    }

    pub fn map_lock_surface(&mut self, lock: &ExtSessionLockV1, handle: &QueueHandle<Self>) {
        let surface = self.compositor.create_surface(handle, ());
        lock.get_lock_surface(&surface, &self.output, handle, self.surfaces.len());
        self.surfaces.push(Mapped {
            surface,
            shell_surface: None,
            toplevel: None,
            size: self.output_size,
        });
    }

    pub fn draw(&self, index: usize, handle: &QueueHandle<Self>) -> anyhow::Result<()> {
        let mapped = self.surface(index)?;
        let (width, height) = mapped.size;
        let stride = width * BYTES_PER_PIXEL;
        let file = File::from(rustix::fs::memfd_create(
            "input-probe",
            rustix::fs::MemfdFlags::CLOEXEC,
        )?);
        file.set_len(u64::try_from(stride * height)?)?;
        let pool = self
            .shm
            .create_pool(file.as_fd(), stride * height, handle, ());
        let buffer = pool.create_buffer(0, width, height, stride, Format::Xrgb8888, handle, ());
        pool.destroy();
        mapped.surface.attach(Some(&buffer), 0, 0);
        mapped.surface.damage_buffer(0, 0, width, height);
        mapped.surface.commit();
        Ok(())
    }

    pub fn name_of(&self, surface: &WlSurface) -> String {
        self.surfaces
            .iter()
            .position(|mapped| mapped.surface == *surface)
            .map_or_else(|| "?".to_owned(), |index| index.to_string())
    }
}
