//! A Wayland client's `xdg_popup` that grabs the keyboard: a popover or an address-bar popup that has a text field of its own.

use std::io::Write as _;
use std::os::fd::AsFd;

use wayland_client::protocol::{wl_shm, wl_surface};
use wayland_client::{Connection, Dispatch, QueueHandle};
use wayland_protocols::xdg::shell::client::{xdg_popup, xdg_positioner, xdg_surface};

use super::{App, Client, Window};

impl Dispatch<xdg_positioner::XdgPositioner, ()> for App {
    fn event(
        _: &mut Self,
        _: &xdg_positioner::XdgPositioner,
        _: xdg_positioner::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_popup::XdgPopup, ()> for App {
    fn event(
        _: &mut Self,
        _: &xdg_popup::XdgPopup,
        _: xdg_popup::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// One popup's protocol objects.
pub struct Popup {
    pub surface: wl_surface::WlSurface,
    _xdg_surface: xdg_surface::XdgSurface,
    _popup: xdg_popup::XdgPopup,
}

impl Client {
    /// Maps a popup of `parent` whose top left corner is at (`x`, `y`) in the parent's window geometry, `size` big, and has it
    /// grab the keyboard with the serial of the keyboard's last `enter`, as a popover does when it opens.
    pub fn map_grabbed_popup(&mut self, parent: &Window, at: (i32, i32), size: (i32, i32)) -> Popup {
        let surface = self.compositor.create_surface(&self.qh, ());
        let xdg_surface = self.wm_base.get_xdg_surface(&surface, &self.qh, ());
        let positioner = self.wm_base.create_positioner(&self.qh, ());
        positioner.set_size(size.0, size.1);
        positioner.set_anchor_rect(at.0, at.1, 1, 1);
        positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
        positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
        let popup = xdg_surface.get_popup(Some(&parent.xdg_surface), &positioner, &self.qh, ());
        positioner.destroy();
        popup.grab(&self.seat, self.app.keyboard_serial);
        surface.commit();
        self.roundtrip();

        let (width, height) = size;
        let stride = width * 4;
        let length = stride * height;
        let mut file = tempfile::tempfile().expect("a shared memory file");
        file.write_all(&vec![0u8; usize::try_from(length).expect("a positive size")])
            .expect("the buffer's pixels");
        let pool = self.shm.create_pool(file.as_fd(), length, &self.qh, ());
        let buffer = pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, &self.qh, ());
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, width, height);
        surface.commit();
        self.roundtrip();
        Popup {
            surface,
            _xdg_surface: xdg_surface,
            _popup: popup,
        }
    }
}
