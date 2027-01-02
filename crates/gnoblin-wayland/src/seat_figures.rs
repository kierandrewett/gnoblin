//! The main seat's pointer and keyboard as the session snapshot carries them: the `seat` object of the IPC.
//!
//! The figures are read from what the compositor already decided, not decided again: the surface the seat's pointer
//! has focus on (the one a client hears the pointer enter), the plugin node its ray hits (`pointer_target`), the keyboard's
//! modifiers and the layout the seat's keymap was built from. Reading them costs a ray cast and a few lookups, so they are
//! read at most once per [`PERIOD`] and only after something that moves them happened (the pointer moved, a modifier or the
//! layout changed, a window came or went): a session whose pointer is still publishes nothing, and one whose pointer moves
//! publishes four times a second, the last place it had when the period ended.
//!
//! # Failure modes
//!
//! 1. **The last motion of a burst is never published:** a move inside a period only marks the figures stale, and the loop is
//!    woken for the period's end while they are (`wake.rs`), so the place the pointer stopped at is published.
//! 2. **A window that appears under a still pointer is not seen:** a publication of the window state marks the figures stale
//!    too, and the pointer's focus follows the windows then.
//! 3. **The figures are read for a seat that has no output:** the pointer is over none, and the figures say so (`none`, no output)
//!    instead of a position on an output that is gone.

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use smithay::desktop::{PopupManager, find_popup_root_surface};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::{get_parent, get_role};
use smithay::wayland::shell::xdg::XDG_POPUP_ROLE;

use crate::glue::ClientState;
use crate::gpu_memory::Publisher;
use crate::observation::{ObservedCounts, ObservedSeat, PointerOwner, PointerSurface};
use crate::state::State;

/// The shortest time between two publications of the seat's figures.
pub(crate) const PERIOD: Duration = Duration::from_millis(250);

/// The seat's figures as they were last read, and when they are next read.
#[derive(Debug)]
pub(crate) struct SeatFigures {
    /// When the figures are next read.
    publisher: Publisher,
    /// Whether something that moves them happened since they were read.
    stale: bool,
    seat: ObservedSeat,
    counts: ObservedCounts,
    /// The state of every client that connected, held weakly: it is gone once the connection is.
    clients: Vec<Weak<ClientState>>,
}

impl Default for SeatFigures {
    fn default() -> Self {
        // A publisher answers "no" to its first question and starts its period there; started now, the first period that
        // ends after a change is waited for too.
        let mut publisher = Publisher::new(PERIOD);
        publisher.due(Instant::now());
        Self {
            publisher,
            stale: false,
            seat: ObservedSeat::default(),
            counts: ObservedCounts::default(),
            clients: Vec::new(),
        }
    }
}

impl SeatFigures {
    /// Something that moves the figures happened: the next period reads them again.
    pub(crate) fn mark_stale(&mut self) {
        self.stale = true;
    }

    /// A client connected: it is counted until its connection ends.
    pub(crate) fn track_client(&mut self, client: &Arc<ClientState>) {
        self.clients.retain(|held| held.strong_count() > 0);
        self.clients.push(Arc::downgrade(client));
        self.stale = true;
    }

    /// How many clients are connected.
    fn live_clients(&self) -> usize {
        self.clients.iter().filter(|held| held.strong_count() > 0).count()
    }

    /// The seat as last read.
    pub(crate) fn seat(&self) -> &ObservedSeat {
        &self.seat
    }

    /// The counts as last read.
    pub(crate) fn counts(&self) -> ObservedCounts {
        self.counts
    }

    /// How long the loop may sleep before the figures are read, `None` while nothing is stale. Asked as the loop goes to sleep, so
    /// what changed during the turn that is ending is waited for too.
    pub(crate) fn wake(&mut self, now: Instant) -> Option<Duration> {
        self.publisher.set_pending(self.stale);
        self.publisher.wake(now)
    }
}

impl State {
    /// Reads the seat's figures and the session's counts when they are stale and a period has passed since the last reading, and
    /// publishes the window state when they differ; otherwise only notes whether the loop is owed a turn for the period's end.
    pub(crate) fn publish_seat_figures(&mut self) {
        if !self.seat_figures.stale {
            self.seat_figures.publisher.set_pending(false);
            return;
        }
        if !self.seat_figures.publisher.due(Instant::now()) {
            self.seat_figures.publisher.set_pending(true);
            return;
        }
        let seat = self.observed_seat();
        let counts = self.observed_counts();
        self.seat_figures.stale = false;
        if seat != self.seat_figures.seat || counts != self.seat_figures.counts {
            self.seat_figures.seat = seat;
            self.seat_figures.counts = counts;
            self.publish();
        }
    }

    /// How many clients are connected and popups open now.
    fn observed_counts(&self) -> ObservedCounts {
        let roots = self
            .windows
            .values()
            .filter_map(|entry| entry.surface.wl_surface())
            .chain(
                self.layers
                    .entries
                    .iter()
                    .map(|entry| entry.surface.wl_surface().clone()),
            );
        ObservedCounts {
            clients: self.seat_figures.live_clients(),
            popups: roots.map(|root| PopupManager::popups_for_surface(&root).count()).sum(),
        }
    }

    /// The seat as it is now.
    pub(crate) fn observed_seat(&self) -> ObservedSeat {
        let position = self.pointer_position;
        let on = self
            .outputs
            .iter()
            .find(|entry| {
                let rect = entry.rect;
                position.x >= f64::from(rect.x)
                    && position.y >= f64::from(rect.y)
                    && position.x < f64::from(rect.x) + f64::from(rect.width)
                    && position.y < f64::from(rect.y) + f64::from(rect.height)
            })
            .map(|entry| {
                (
                    entry.output.name(),
                    position.x - f64::from(entry.rect.x),
                    position.y - f64::from(entry.rect.y),
                )
            });
        let (pointer_output, pointer_x, pointer_y) = on.unwrap_or_default();
        // A pointer no device has placed is at the layout's corner by default and is over nothing. Reading it would ask the
        // plugins' hit tests about a point the pointer was never at, and a hit test that counts entries fires on it.
        let (surface, owner) = if pointer_output.is_empty() || !self.pointer_placed {
            (PointerSurface::None, PointerOwner::None)
        } else {
            self.pointer_owner(position)
        };
        let state = self.keyboard.modifier_state();
        let modifiers = [
            (state.shift, "shift"),
            (state.ctrl, "ctrl"),
            (state.alt, "alt"),
            (state.logo, "super"),
            (state.iso_level3_shift, "altgr"),
            (state.caps_lock, "caps-lock"),
            (state.num_lock, "num-lock"),
        ]
        .into_iter()
        .filter_map(|(held, name)| held.then_some(name))
        .collect();
        ObservedSeat {
            pointer_output,
            pointer_x,
            pointer_y,
            surface,
            owner,
            layout: self
                .keyboard_tables
                .sources
                .get(self.keyboard_tables.active)
                .map(|source| source.id())
                .unwrap_or_default(),
            modifiers,
        }
    }

    /// What the pointer at `position` is over and whose it is.
    fn pointer_owner(
        &self,
        position: smithay::utils::Point<f64, smithay::utils::Logical>,
    ) -> (PointerSurface, PointerOwner) {
        // A node the plugin drew covers what is under it, and a window's own node is the window's.
        if let Some((node, _)) = self.pointer_target(position)
            && self.composer.window_of_node(node).is_none()
        {
            return (PointerSurface::Plugin, PointerOwner::Plugin(node.get()));
        }
        let Some(surface) = self.pointer_surface() else {
            return (PointerSurface::None, PointerOwner::None);
        };
        let mut root = surface;
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        if get_role(&root) == Some(XDG_POPUP_ROLE) {
            let owner = self
                .popups
                .find_popup(&root)
                .and_then(|popup| find_popup_root_surface(&popup).ok())
                .map(|owner| self.client_name_of(&owner))
                .unwrap_or_default();
            return (PointerSurface::Popup, PointerOwner::Client(owner));
        }
        if self
            .layers
            .entries
            .iter()
            .any(|entry| entry.surface.wl_surface() == &root)
        {
            return (PointerSurface::Layer, PointerOwner::Client(self.client_name_of(&root)));
        }
        if self.window_of(&root).is_some() {
            return (PointerSurface::Window, PointerOwner::Client(self.client_name_of(&root)));
        }
        // A surface no window, layer or popup claims (a cursor, a drag icon, an X11 menu): a client's all the same.
        (PointerSurface::Popup, PointerOwner::Client(self.client_name_of(&root)))
    }

    /// The name of the application a root surface belongs to: a window's application id, a layer surface's namespace, else
    /// its process's name; empty when none is known.
    fn client_name_of(&self, root: &WlSurface) -> String {
        if let Some(window) = self.window_of(root)
            && let Some(entry) = self.windows.get(&window)
        {
            if !entry.app_id.is_empty() {
                return entry.app_id.clone();
            }
            if let Some(pid) = self.window_process(window).and_then(crate::WindowProcess::pid)
                && let Ok(name) = std::fs::read_to_string(format!("/proc/{pid}/comm"))
            {
                return name.trim().to_owned();
            }
            return String::new();
        }
        if let Some(entry) = self
            .layers
            .entries
            .iter()
            .find(|entry| entry.surface.wl_surface() == root)
        {
            return entry.namespace.clone();
        }
        String::new()
    }
}
