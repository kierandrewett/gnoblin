//! The window an output is on the host: who draws its frame, and the size the host configured.
//!
//! Gnoblin draws no window frame of its own. Each toplevel asks the host to draw the frame (`xdg-decoration`,
//! server-side) and the session uses it when it is offered:
//!
//! | The host                                   | The window                                          |
//! | ------------------------------------------ | --------------------------------------------------- |
//! | answers server-side (Sway, KDE, a Gnoblin) | has the host's frame, or the frame its plugin draws |
//! | answers client-side (GNOME)                | has no frame                                        |
//! | has no `xdg-decoration`                    | has no frame                                        |
//!
//! The session's output is the size of the whole window, as the host configured it ([`content_size`]).
//!
//! 1. **A configure is collected, then decided.** `xdg_toplevel.configure` states the window's size and the
//!    `xdg_surface.configure` that ends the batch is when it is read ([`Handler::close_configure`]).
//! 2. **The host's answer is kept.** [`Handler::decoration_answer`] says what the host answered, so a test (and a log) can
//!    tell a host that draws the frame from one that does not.

use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::xdg::decoration::zv1::client::{zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1};

use gnoblin_types::Size;

use crate::log;

use super::{Handler, OutputKey};

/// What the host said when it was asked for a server-side frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DecorationAnswer {
    /// The host draws the frame.
    Server,
    /// The window would have to draw it, and Gnoblin draws none: the window has no frame.
    Client,
}

/// One output's window on the host: the host's answer and the configure being read.
#[derive(Debug, Default)]
pub(super) struct HostWindow {
    /// What the host answered when asked for a server-side frame. [`None`] while it has not, and for a host that has no
    /// `xdg-decoration`.
    answer: Option<DecorationAnswer>,
    /// The window's size from the configure being collected.
    pending: Option<(i32, i32)>,
}

/// The size the session's output takes for a configure of `width` by `height`, or `fallback` when the host leaves the
/// size to the session (either axis zero or less).
pub(super) fn content_size(width: i32, height: i32, fallback: Size) -> Size {
    if width > 0 && height > 0 {
        Size::new(width.unsigned_abs(), height.unsigned_abs())
    } else {
        fallback
    }
}

impl Handler {
    /// A toplevel configure arrived: its size is kept until the `xdg_surface.configure` that ends the batch.
    pub(super) fn note_window_configure(&mut self, index: usize, width: i32, height: i32) {
        if let Some(Some(objects)) = self.objects.get_mut(index) {
            objects.window.pending = Some((width, height));
        }
    }

    /// What the host answered when `index` asked it to draw the frame, if it has.
    pub(crate) fn decoration_answer(&self, index: usize) -> Option<DecorationAnswer> {
        self.objects.get(index)?.as_ref()?.window.answer
    }

    /// The host answered what it draws.
    fn note_decoration_answer(&mut self, index: usize, answer: DecorationAnswer) {
        if let Some(Some(objects)) = self.objects.get_mut(index) {
            if objects.window.answer != Some(answer) {
                log::debug!(area = "nested", ?answer, "the host answered who draws the window frame");
            }
            objects.window.answer = Some(answer);
        }
    }

    /// An `xdg_surface.configure` ended a batch: tells the table the size the session's output takes.
    pub(super) fn close_configure(&mut self, index: usize) {
        let initial = self.initial_size;
        let Some(Some(objects)) = self.objects.get_mut(index) else {
            return;
        };
        let (width, height) = objects.window.pending.take().unwrap_or((0, 0));
        self.table.configure(index, content_size(width, height, initial));
    }
}

wayland_client::delegate_noop!(Handler: ignore zxdg_decoration_manager_v1::ZxdgDecorationManagerV1);

impl Dispatch<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1, OutputKey> for Handler {
    fn event(
        state: &mut Self,
        _: &zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
        event: zxdg_toplevel_decoration_v1::Event,
        key: &OutputKey,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_toplevel_decoration_v1::Event::Configure { mode } = event {
            match mode {
                WEnum::Value(zxdg_toplevel_decoration_v1::Mode::ServerSide) => {
                    state.note_decoration_answer(key.0, DecorationAnswer::Server);
                }
                WEnum::Value(zxdg_toplevel_decoration_v1::Mode::ClientSide) => {
                    state.note_decoration_answer(key.0, DecorationAnswer::Client);
                }
                _ => {}
            }
        }
    }
}
