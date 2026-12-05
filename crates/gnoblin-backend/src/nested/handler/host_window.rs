//! The window an output is on the host: who draws its frame, and the size the output takes.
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
//! The session's output is the size of the whole window: the size the host configured ([`content_size`]), or the size the
//! session chose for it ([`Handler::choose_content`]), which the host is then told is the window's smallest and largest.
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

/// One output's window on the host: the host's answer, the configure being read and the size the output takes.
#[derive(Debug)]
pub(super) struct HostWindow {
    /// What the host answered when asked for a server-side frame. [`None`] while it has not, and for a host that has no
    /// `xdg-decoration`.
    answer: Option<DecorationAnswer>,
    /// The window's size from the configure being collected.
    pending: Option<(i32, i32)>,
    /// The size of the session's output the last configure asked for.
    asked: Size,
    /// The size the session chose for its output over the host's ([`Handler::choose_content`]), or [`None`] while it
    /// follows the host's configure.
    chosen: Option<Size>,
    /// The window size the host was last told as both the smallest and the largest, so it does not resize a window
    /// whose size the session chose; [`None`] while it was told no limit.
    limits: Option<Size>,
}

impl HostWindow {
    /// A window that has had no configure: its output starts at `initial`.
    pub(super) fn new(initial: Size) -> Self {
        Self {
            answer: None,
            pending: None,
            asked: initial,
            chosen: None,
            limits: None,
        }
    }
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

    /// An `xdg_surface.configure` ended a batch: the size it asked for is kept and the window is laid out.
    pub(super) fn close_configure(&mut self, index: usize) {
        let initial = self.initial_size;
        let Some(Some(objects)) = self.objects.get_mut(index) else {
            return;
        };
        let (width, height) = objects.window.pending.take().unwrap_or((0, 0));
        objects.window.asked = content_size(width, height, initial);
        self.lay_out(index);
    }

    /// The size of `index`'s output the host's last configure asked for, in the host's logical pixels.
    pub(crate) fn asked_content(&self, index: usize) -> Option<Size> {
        Some(self.objects.get(index)?.as_ref()?.window.asked)
    }

    /// Has `index`'s output take `chosen` (in the host's logical pixels) whatever size the host's configures ask for,
    /// or follow them again with [`None`]. The host is told the window's size is fixed, so it does not offer to resize
    /// it; the table hears the size as it hears a configure's.
    pub(crate) fn choose_content(&mut self, index: usize, chosen: Option<Size>) {
        let Some(Some(objects)) = self.objects.get_mut(index) else {
            return;
        };
        if objects.window.chosen == chosen {
            return;
        }
        objects.window.chosen = chosen;
        self.lay_out(index);
    }

    /// Lays out `index`'s window from what the host asked for and what the session chose: the content, and the size
    /// limits the host is told. The table hears the content.
    fn lay_out(&mut self, index: usize) {
        let Some(Some(objects)) = self.objects.get_mut(index) else {
            return;
        };
        let window = &mut objects.window;
        let content = window.chosen.unwrap_or(window.asked);
        // The limits are the window's whole size, as `xdg_toplevel.set_min_size` states it: the content, since the
        // session draws no frame round it.
        let limits = window.chosen.map(|_| content);
        if window.limits != limits {
            let (width, height) = limits.map_or((0, 0), |size| {
                (
                    i32::try_from(size.width).unwrap_or(i32::MAX),
                    i32::try_from(size.height).unwrap_or(i32::MAX),
                )
            });
            objects.toplevel.set_min_size(width, height);
            objects.toplevel.set_max_size(width, height);
            window.limits = limits;
        }
        self.table.configure(index, content);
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
