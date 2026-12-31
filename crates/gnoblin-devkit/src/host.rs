//! The host desktop's keyboard, read beside winit on winit's own Wayland connection.
//!
//! egui reports keys after a layout and has no Super key, and winit has no keyboard-shortcuts inhibitor, so the devkit
//! opens a second event queue on the `wl_display` winit already has (the same client, so the same surfaces) and binds
//! its own `wl_seat` and `wl_keyboard`. A compositor sends every keyboard object of the focused client the same events,
//! so this one sees the raw evdev code of every key pressed while a devkit window has the keyboard, and the keymap and
//! modifier state they mean, and:
//!
//! - while [`HostFlags::forward`] is set (the picture of the focused window has the egui focus), sends each press and
//!   release to the session over the devkit link ([`HostSeat`]), with the host keyboard's keymap and modifiers; keys it
//!   pressed there are released when the window loses the keyboard or the picture loses the focus, so none stays held in
//!   the session; the devkit's own shortcut ([`STATS_SHORTCUT`]: Ctrl+Shift+F12, which the window takes to show or hide
//!   the stats overlay) never goes;
//! - while [`HostFlags::grab`] is set, asks the desktop to inhibit its own shortcuts on the focused devkit surface
//!   (`zwp_keyboard_shortcuts_inhibit_manager_v1`), so Super, Alt+Tab and the like reach the session; the desktop
//!   reports whether it granted that in [`HostFlags::grab_active`].
//!
//! The reader sleeps until the desktop sends it something or the window changes a flag ([`HostFlags::set_forward`]), so an
//! idle desktop costs it no wakeups.
//!
//! The reader also keeps the desktop's `wp_presentation` ([`crate::presentation`]), which tells the window how fast the
//! monitor it is on refreshes and when each of its paints was shown. It binds no `wl_output` here: see that module.
//!
//! This module makes the crate's first `unsafe` call: adopting winit's `wl_display` ([`adopt`]). The second is in
//! [`crate::presentation`], which makes a proxy of the window's `wl_surface`.

use std::collections::BTreeSet;
use std::os::fd::OwnedFd;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use raw_window_handle::{HasDisplayHandle as _, RawDisplayHandle};
use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy as _, QueueHandle, WEnum};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1 as InhibitManager;
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibitor_v1::{
    self, ZwpKeyboardShortcutsInhibitorV1 as Inhibitor,
};

use gnoblin_devkit::display::DisplayHandle;

use crate::presentation::{Binding, HostPresentation, lone_output_refresh};

/// The `wl_seat` version bound: 5 has every keyboard event the devkit reads.
const SEAT_VERSION: u32 = 5;

/// How long the reader waits for the desktop when it has no descriptor to be woken by, in nanoseconds: only when the kernel
/// refused the eventfd, which leaves it looking at the flags this often.
const TURN_NANOS: i64 = 50_000_000;

/// The evdev codes of the Ctrl, Shift and F12 keys.
const KEY_LEFTCTRL: u32 = 29;
const KEY_RIGHTCTRL: u32 = 97;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_RIGHTSHIFT: u32 = 54;
const KEY_F12: u32 = 88;

/// The devkit's one shortcut, which shows or hides the stats overlay: Ctrl+Shift+F12, a chord a session never needs.
/// The window takes it from egui's keys; the key reader keeps its F12 from the session. Every other chord is the
/// session's (Ctrl+Shift+R, a browser's hard reload, among them).
pub const STATS_SHORTCUT: eframe::egui::KeyboardShortcut = eframe::egui::KeyboardShortcut::new(
    eframe::egui::Modifiers::CTRL.plus(eframe::egui::Modifiers::SHIFT),
    eframe::egui::Key::F12,
);

/// Whether pressing `code` with the keys `down` held is the devkit's own shortcut ([`STATS_SHORTCUT`]).
fn devkit_shortcut(code: u32, down: &BTreeSet<u32>) -> bool {
    code == KEY_F12
        && (down.contains(&KEY_LEFTCTRL) || down.contains(&KEY_RIGHTCTRL))
        && (down.contains(&KEY_LEFTSHIFT) || down.contains(&KEY_RIGHTSHIFT))
}

/// What the window and the key reader share.
///
/// The reader sleeps until the desktop sends it something. The window changes [`HostFlags::forward`] and
/// [`HostFlags::grab`] through [`HostFlags::set_forward`] and [`HostFlags::set_grab`], which wake it to follow them.
#[derive(Debug)]
pub struct HostFlags {
    /// Keys go to the session: the focused window's stream has the focus.
    pub forward: AtomicBool,
    /// The window asks for the desktop's shortcuts.
    pub grab: AtomicBool,
    /// The desktop granted the shortcuts to the focused devkit surface.
    pub grab_active: AtomicBool,
    /// The desktop offers the shortcut inhibitor.
    pub can_grab: AtomicBool,
    /// Readable when a flag changed or the reader is to end; `None` when the kernel refused the descriptor.
    wake: Option<OwnedFd>,
}

impl Default for HostFlags {
    fn default() -> Self {
        Self {
            forward: AtomicBool::new(false),
            grab: AtomicBool::new(false),
            grab_active: AtomicBool::new(false),
            can_grab: AtomicBool::new(false),
            wake: rustix::event::eventfd(
                0,
                rustix::event::EventfdFlags::CLOEXEC | rustix::event::EventfdFlags::NONBLOCK,
            )
            .ok(),
        }
    }
}

impl HostFlags {
    /// Sets [`HostFlags::forward`] and wakes the reader to release the keys it holds when it turned off.
    pub fn set_forward(&self, on: bool) {
        if self.forward.swap(on, Ordering::Relaxed) != on {
            self.wake();
        }
    }

    /// Sets [`HostFlags::grab`] and wakes the reader to ask the desktop for the shortcuts, or to give them back.
    pub fn set_grab(&self, on: bool) {
        if self.grab.swap(on, Ordering::Relaxed) != on {
            self.wake();
        }
    }

    /// Ends the reader's sleep.
    fn wake(&self) {
        if let Some(wake) = &self.wake {
            let _ = rustix::io::write(wake, &1_u64.to_ne_bytes());
        }
    }

    /// Takes the signal, so the next sleep lasts until a new one.
    fn settle(&self) {
        if let Some(wake) = &self.wake {
            let mut counter = [0_u8; 8];
            let _ = rustix::io::read(wake, &mut counter);
        }
    }
}

/// Where the host keyboard's keys go: the session the window shows, and what a session the devkit starts later is told
/// first (the keymap and the modifiers), so a session started again reads the keys the same way.
#[derive(Debug, Default)]
pub struct HostSeat {
    display: Mutex<Option<DisplayHandle>>,
    keymap: Mutex<Option<Arc<[u8]>>>,
    modifiers: Mutex<Option<[u32; 4]>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl HostSeat {
    /// Sends the keys to `display` from now on (to nothing while a session restarts), with the keymap and modifiers
    /// first.
    pub fn attach(&self, display: Option<DisplayHandle>) {
        if let Some(display) = &display {
            if let Some(keymap) = lock(&self.keymap).clone() {
                display.keymap(keymap);
            }
            if let Some(state) = *lock(&self.modifiers) {
                display.modifiers(state);
            }
        }
        *lock(&self.display) = display;
    }

    fn key(&self, code: u32, pressed: bool) {
        if let Some(display) = lock(&self.display).as_ref() {
            display.key(code, pressed);
        }
    }

    fn keymap(&self, keymap: Arc<[u8]>) {
        *lock(&self.keymap) = Some(Arc::clone(&keymap));
        if let Some(display) = lock(&self.display).as_ref() {
            display.keymap(keymap);
        }
    }

    fn modifiers(&self, state: [u32; 4]) {
        *lock(&self.modifiers) = Some(state);
        if let Some(display) = lock(&self.display).as_ref() {
            display.modifiers(state);
        }
    }
}

/// The running key reader; dropping it stops its thread.
pub struct HostInput {
    quit: Arc<AtomicBool>,
    /// What the reader is woken through when it is to end.
    flags: Arc<HostFlags>,
    thread: Option<JoinHandle<()>>,
    presentation: HostPresentation,
}

impl HostInput {
    /// The desktop's presentation feedback for the window's paints, and the refresh rate of its monitor
    /// ([`crate::presentation`]).
    #[must_use]
    pub fn presentation(&self) -> HostPresentation {
        self.presentation.clone()
    }
}

impl HostInput {
    /// Starts reading the host keyboard on the display of `window` (the root window's creation context), sharing
    /// `flags` with the window and sending keys to `sink`.
    ///
    /// # Errors
    ///
    /// Why it cannot: the window is not on Wayland, or the registry could not be read.
    pub fn start(
        window: &eframe::CreationContext<'_>,
        flags: Arc<HostFlags>,
        sink: Arc<HostSeat>,
    ) -> Result<Self, String> {
        let handle = window
            .display_handle()
            .map_err(|error| format!("the window has no display handle: {error}"))?;
        let RawDisplayHandle::Wayland(wayland) = handle.as_raw() else {
            return Err("the window is not on Wayland".to_owned());
        };
        let connection = adopt(wayland.display);
        let mut queue: EventQueue<HostState> = connection.new_event_queue();
        let handle = queue.handle();
        connection.display().get_registry(&handle, ());
        let mut state = HostState {
            flags: Arc::clone(&flags),
            keys: {
                let sink = Arc::clone(&sink);
                Box::new(move |code, pressed| sink.key(code, pressed))
            },
            sink,
            handle,
            seat: None,
            keyboard: None,
            manager: None,
            focus: None,
            inhibitors: Vec::new(),
            held: BTreeSet::new(),
            down: BTreeSet::new(),
            presentation: Binding::new(lone_output_refresh()),
        };
        queue
            .roundtrip(&mut state)
            .map_err(|error| format!("the desktop's registry could not be read: {error}"))?;
        // The presentation bound above states its clock on the next round trip.
        queue
            .roundtrip(&mut state)
            .map_err(|error| format!("the desktop's presentation clock could not be read: {error}"))?;
        state.flags.can_grab.store(state.manager.is_some(), Ordering::Relaxed);
        let presentation = state.presentation.handle(&connection, &state.handle);
        if state.seat.is_none() {
            return Err("the desktop has no seat".to_owned());
        }
        let quit = Arc::new(AtomicBool::new(false));
        let thread = std::thread::Builder::new()
            .name("devkit-keys".to_owned())
            .spawn({
                let quit = Arc::clone(&quit);
                move || read_keys(&connection, &mut queue, &mut state, &quit)
            })
            .map_err(|error| format!("the key reader could not start: {error}"))?;
        Ok(Self {
            quit,
            flags,
            thread: Some(thread),
            presentation,
        })
    }
}

impl Drop for HostInput {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::Relaxed);
        self.flags.wake();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A connection on winit's `wl_display`, which winit keeps owning (it is not closed when this connection drops).
#[allow(unsafe_code)]
fn adopt(display: NonNull<std::ffi::c_void>) -> Connection {
    // SAFETY: `display` is the `wl_display` of winit's event loop, which the window's display handle names. It stays
    // valid until the event loop is dropped, which is after the application is dropped; the application drops its
    // `HostInput` first, which joins the only thread that uses this connection. libwayland allows a second queue and a
    // second reader on one display, which is what `prepare_read` below does.
    let backend = unsafe { wayland_client::backend::Backend::from_foreign_display(display.as_ptr().cast()) };
    Connection::from_backend(backend)
}

/// What ended the reader's sleep.
#[derive(Debug, Eq, PartialEq)]
enum Woken {
    /// The desktop sent something (or hung up).
    Desktop,
    /// The window changed a flag, or the reader is to end.
    Flags,
    /// Nothing: only when the kernel refused the flags' descriptor, which leaves the sleep [`TURN_NANOS`] long.
    Neither,
}

/// Sleeps until `desktop` is readable or `flags` are signalled, with no deadline unless the flags have no descriptor.
fn sleep_until_woken(desktop: std::os::fd::BorrowedFd<'_>, flags: &HostFlags) -> Woken {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let mut fds = vec![PollFd::new(&desktop, PollFlags::IN)];
    if let Some(wake) = &flags.wake {
        fds.push(PollFd::new(wake, PollFlags::IN));
    }
    let deadline = flags.wake.is_none().then_some(Timespec {
        tv_sec: 0,
        tv_nsec: TURN_NANOS,
    });
    let _ = poll(&mut fds, deadline.as_ref());
    if !fds[0].revents().is_empty() {
        return Woken::Desktop;
    }
    if fds.get(1).is_some_and(|wake| !wake.revents().is_empty()) {
        flags.settle();
        return Woken::Flags;
    }
    Woken::Neither
}

/// The reader's loop: dispatch what arrived, sleep until the desktop sends something or a flag changes, read, and follow the
/// flags. The wait is a `poll` with no deadline: an idle desktop wakes it only when it has something to say.
fn read_keys(connection: &Connection, queue: &mut EventQueue<HostState>, state: &mut HostState, quit: &AtomicBool) {
    while !quit.load(Ordering::Relaxed) {
        if queue.dispatch_pending(state).is_err() {
            break;
        }
        state.follow_flags();
        if connection.flush().is_err() {
            break;
        }
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let readable = sleep_until_woken(guard.connection_fd(), &state.flags) == Woken::Desktop;
        if readable {
            // A read another reader (winit) already did answers nothing new; the events for this queue are queued.
            let _ = guard.read();
        }
    }
    state.release_held();
    state.drop_inhibitors();
    let _ = connection.flush();
}

/// The key reader's objects and what it holds in the session.
pub(crate) struct HostState {
    flags: Arc<HostFlags>,
    /// Where a key goes: the session ([`HostSeat::key`]), or a test's list.
    keys: Box<dyn Fn(u32, bool) + Send>,
    /// Where the keymap and the modifiers go.
    sink: Arc<HostSeat>,
    handle: QueueHandle<HostState>,
    seat: Option<WlSeat>,
    keyboard: Option<WlKeyboard>,
    manager: Option<InhibitManager>,
    /// The devkit surface that has the keyboard.
    focus: Option<WlSurface>,
    /// The inhibitors made, by surface.
    inhibitors: Vec<(WlSurface, Inhibitor)>,
    /// The keys pressed in the session and not released yet.
    held: BTreeSet<u32>,
    /// Every key of the host keyboard held down on a devkit surface, whether it went to the session or not.
    down: BTreeSet<u32>,
    /// The desktop's presentation feedback ([`crate::presentation`]).
    pub(crate) presentation: Binding,
}

impl HostState {
    fn send_key(&self, code: u32, pressed: bool) {
        (self.keys)(code, pressed);
    }

    /// A key of the host keyboard: a press goes to the session while keys go there, unless it is the devkit's own
    /// shortcut, and a release goes after a press that went, whatever the flags say now.
    fn key(&mut self, code: u32, pressed: bool) {
        if pressed {
            let ours = devkit_shortcut(code, &self.down);
            self.down.insert(code);
            if !ours && self.flags.forward.load(Ordering::Relaxed) && self.held.insert(code) {
                self.send_key(code, true);
            }
        } else {
            self.down.remove(&code);
            if self.held.remove(&code) {
                self.send_key(code, false);
            }
        }
    }

    /// Releases every key held in the session.
    fn release_held(&mut self) {
        for code in std::mem::take(&mut self.held) {
            self.send_key(code, false);
        }
    }

    fn drop_inhibitors(&mut self) {
        for (_, inhibitor) in self.inhibitors.drain(..) {
            inhibitor.destroy();
        }
        self.flags.grab_active.store(false, Ordering::Relaxed);
    }

    /// Releases held keys once keys stop going to the session, and makes or drops the inhibitor as the grab says.
    fn follow_flags(&mut self) {
        if !self.flags.forward.load(Ordering::Relaxed) && !self.held.is_empty() {
            self.release_held();
        }
        if !self.flags.grab.load(Ordering::Relaxed) {
            if !self.inhibitors.is_empty() {
                self.drop_inhibitors();
            }
            return;
        }
        let (Some(manager), Some(seat), Some(focus)) = (&self.manager, &self.seat, &self.focus) else {
            return;
        };
        if self.inhibitors.iter().any(|(surface, _)| surface.id() == focus.id()) {
            return;
        }
        let inhibitor = manager.inhibit_shortcuts(focus, seat, &self.handle, ());
        self.inhibitors.push((focus.clone(), inhibitor));
    }
}

impl Dispatch<WlRegistry, ()> for HostState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            if interface == WlSeat::interface().name && state.seat.is_none() {
                state.seat = Some(registry.bind(name, version.min(SEAT_VERSION), handle, ()));
            } else if interface == InhibitManager::interface().name && state.manager.is_none() {
                state.manager = Some(registry.bind(name, 1, handle, ()));
            } else {
                state.presentation.bind(registry, name, &interface, version, handle);
            }
        }
    }
}

impl Dispatch<WlSeat, ()> for HostState {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        {
            let has_keyboard = capabilities.contains(wl_seat::Capability::Keyboard);
            if has_keyboard && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(handle, ()));
            } else if !has_keyboard && let Some(keyboard) = state.keyboard.take() {
                state.release_held();
                if keyboard.version() >= 3 {
                    keyboard.release();
                }
            }
        }
    }
}

impl Dispatch<WlKeyboard, ()> for HostState {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { surface, .. } => {
                state.focus = Some(surface);
                state.follow_flags();
            }
            wl_keyboard::Event::Leave { .. } => {
                state.focus = None;
                state.down.clear();
                state.release_held();
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(key_state),
                ..
            } => match key_state {
                wl_keyboard::KeyState::Pressed => state.key(key, true),
                wl_keyboard::KeyState::Released => state.key(key, false),
                _ => {}
            },
            wl_keyboard::Event::Keymap {
                format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
                fd,
                size,
            } => match read_keymap(fd, size) {
                Ok(keymap) => state.sink.keymap(keymap),
                Err(error) => crate::log::warn!("the host keyboard's keymap could not be read: {error}"),
            },
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => state.sink.modifiers([mods_depressed, mods_latched, mods_locked, group]),
            _ => {}
        }
    }
}

/// The largest keymap read from the host: tens of kilobytes is a large layout.
const MAX_KEYMAP: u32 = 4 * 1024 * 1024;

/// The keymap in the file `fd`, `size` bytes long, as the host sent it.
fn read_keymap(fd: std::os::fd::OwnedFd, size: u32) -> std::io::Result<Arc<[u8]>> {
    use std::os::unix::fs::FileExt as _;
    let mut bytes = vec![0u8; size.min(MAX_KEYMAP) as usize];
    std::fs::File::from(fd).read_exact_at(&mut bytes, 0)?;
    Ok(Arc::from(bytes))
}

impl Dispatch<InhibitManager, ()> for HostState {
    fn event(
        _: &mut Self,
        _: &InhibitManager,
        _: <InhibitManager as wayland_client::Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<Inhibitor, ()> for HostState {
    fn event(
        state: &mut Self,
        inhibitor: &Inhibitor,
        event: zwp_keyboard_shortcuts_inhibitor_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let owned = state.inhibitors.iter().any(|(_, held)| held == inhibitor);
        match event {
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Active if owned => {
                state.flags.grab_active.store(true, Ordering::Relaxed);
            }
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Inactive => {
                state.flags.grab_active.store(false, Ordering::Relaxed);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> (HostState, std::sync::mpsc::Receiver<(u32, bool)>, Arc<HostFlags>) {
        let (sent, received) = std::sync::mpsc::channel();
        let flags = Arc::new(HostFlags::default());
        // A queue handle needs a connection; the tests never send a request, so a closed socket pair serves.
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().expect("a socket pair");
        let connection = Connection::from_socket(ours).expect("a connection");
        let queue: EventQueue<HostState> = connection.new_event_queue();
        let state = HostState {
            flags: Arc::clone(&flags),
            keys: Box::new(move |code, pressed| {
                let _ = sent.send((code, pressed));
            }),
            sink: Arc::new(HostSeat::default()),
            handle: queue.handle(),
            seat: None,
            keyboard: None,
            manager: None,
            focus: None,
            inhibitors: Vec::new(),
            held: [30, 42].into_iter().collect(),
            down: BTreeSet::new(),
            presentation: Binding::new(lone_output_refresh()),
        };
        (state, received, flags)
    }

    #[test]
    fn held_keys_are_released_once_keys_stop_going_to_the_session() {
        let (mut state, received, flags) = state();
        flags.forward.store(true, Ordering::Relaxed);
        state.follow_flags();
        assert!(
            received.try_recv().is_err(),
            "nothing is released while keys go to the session"
        );
        flags.forward.store(false, Ordering::Relaxed);
        state.follow_flags();
        let released: Vec<(u32, bool)> = received.try_iter().collect();
        assert_eq!(released, vec![(30, false), (42, false)]);
        assert!(state.held.is_empty());
    }

    #[test]
    fn a_key_goes_to_the_session_only_while_keys_go_there_and_its_release_always_follows() {
        let (mut state, received, flags) = state();
        state.held.clear();
        state.key(30, true);
        state.key(30, false);
        assert!(received.try_recv().is_err(), "a key typed into the menu stays there");
        flags.forward.store(true, Ordering::Relaxed);
        state.key(30, true);
        flags.forward.store(false, Ordering::Relaxed);
        state.key(30, false);
        assert_eq!(
            received.try_iter().collect::<Vec<_>>(),
            [true, false].map(|pressed| (30, pressed)),
            "the release of a key the session has goes to it after keys stopped going there"
        );
    }

    #[test]
    fn the_devkit_shortcut_never_reaches_the_session_and_other_chords_do() {
        let (mut state, received, flags) = state();
        state.held.clear();
        flags.forward.store(true, Ordering::Relaxed);
        let sent =
            |received: &std::sync::mpsc::Receiver<(u32, bool)>| -> Vec<(u32, bool)> { received.try_iter().collect() };
        // Right Ctrl, left Shift, F12: the modifiers go (the session sees them pressed and released), F12 does not.
        for (code, pressed) in [
            (KEY_RIGHTCTRL, true),
            (KEY_LEFTSHIFT, true),
            (KEY_F12, true),
            (KEY_F12, false),
            (KEY_LEFTSHIFT, false),
            (KEY_RIGHTCTRL, false),
        ] {
            state.key(code, pressed);
        }
        assert_eq!(
            sent(&received),
            [
                (KEY_RIGHTCTRL, true),
                (KEY_LEFTSHIFT, true),
                (KEY_LEFTSHIFT, false),
                (KEY_RIGHTCTRL, false)
            ]
        );
        // F12 alone, and Ctrl+F12, are the session's.
        let session_keys = [
            (KEY_F12, true),
            (KEY_F12, false),
            (KEY_LEFTCTRL, true),
            (KEY_F12, true),
            (KEY_F12, false),
        ];
        for (code, pressed) in session_keys {
            state.key(code, pressed);
        }
        assert_eq!(sent(&received), session_keys);
        assert!(state.down.contains(&KEY_LEFTCTRL));
        assert!(!devkit_shortcut(KEY_F12, &state.down), "Ctrl alone is not the chord");
        let both: BTreeSet<u32> = [KEY_LEFTCTRL, KEY_RIGHTSHIFT].into_iter().collect();
        assert!(devkit_shortcut(KEY_F12, &both), "Ctrl+Shift+F12 is the devkit's");
        assert!(
            !devkit_shortcut(19, &both),
            "Ctrl+Shift+R (R is 19) is the session's: a browser's hard reload"
        );
        assert!(!devkit_shortcut(30, &both), "Ctrl+Shift+A is the session's");
    }

    /// The key reader used to look at the desktop and the flags every 50 ms, twenty wakes a second whether or not a key was
    /// pressed. It sleeps until the desktop sends something or the window changes a flag.
    #[test]
    fn the_reader_sleeps_until_the_desktop_speaks_or_a_flag_changes() {
        use std::os::fd::AsFd as _;
        use std::os::unix::net::UnixStream;

        let (desktop, far) = UnixStream::pair().expect("a socket pair");
        let flags = Arc::new(HostFlags::default());
        let (done, finished) = std::sync::mpsc::channel();
        let sleeper = {
            let flags = Arc::clone(&flags);
            std::thread::spawn(move || {
                for _ in 0..3 {
                    let woken = sleep_until_woken(desktop.as_fd(), &flags);
                    if woken == Woken::Desktop {
                        // The reader reads what the desktop sent, which is what quiets the descriptor.
                        let mut byte = [0_u8; 1];
                        std::io::Read::read_exact(&mut &desktop, &mut byte).expect("the byte");
                    }
                    done.send(woken).expect("the test listens");
                }
            })
        };
        let waited = std::time::Duration::from_millis(400);
        assert!(
            finished.recv_timeout(waited).is_err(),
            "the reader woke by itself within {waited:?}: it polls"
        );
        flags.set_grab(true);
        assert_eq!(
            finished.recv_timeout(std::time::Duration::from_secs(10)),
            Ok(Woken::Flags)
        );
        // A flag that did not change is no news.
        flags.set_grab(true);
        assert!(finished.recv_timeout(std::time::Duration::from_millis(200)).is_err());
        std::io::Write::write_all(&mut &far, b"k").expect("the desktop speaks");
        assert_eq!(
            finished.recv_timeout(std::time::Duration::from_secs(10)),
            Ok(Woken::Desktop)
        );
        // The reader took the signal of the first change, so the next flag change is a new one.
        flags.set_forward(true);
        assert_eq!(
            finished.recv_timeout(std::time::Duration::from_secs(10)),
            Ok(Woken::Flags)
        );
        sleeper.join().expect("the sleeper ends");
    }

    /// The context switches of thread `tid` of this process so far.
    fn switches(tid: &str) -> u64 {
        std::fs::read_to_string(format!("/proc/self/task/{tid}/status"))
            .expect("the thread's status")
            .lines()
            .filter(|line| line.contains("ctxt_switches:"))
            .filter_map(|line| line.split_whitespace().last()?.parse::<u64>().ok())
            .sum()
    }

    /// With the desktop silent the reader does not wake: not to look at the flags, and not while the window waits for a
    /// presentation feedback the desktop holds back (a window it covers or does not show). It used to
    /// wake every two milliseconds then, five hundred times a second, with no frame to answer. It ends when told to.
    #[test]
    fn the_reader_stays_asleep_while_the_desktop_says_nothing() {
        let (mut state, _keys, flags) = state();
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().expect("a socket pair");
        let connection = Connection::from_socket(ours).expect("a connection");
        let mut queue: EventQueue<HostState> = connection.new_event_queue();
        state.handle = queue.handle();
        let quit = Arc::new(AtomicBool::new(false));
        let (named, thread_id) = std::sync::mpsc::channel();
        let reader = {
            let quit = Arc::clone(&quit);
            std::thread::spawn(move || {
                let id = std::fs::read_link("/proc/thread-self").expect("the thread's own entry");
                let id = id.file_name().expect("a thread id").to_string_lossy().into_owned();
                named.send(id).expect("the test listens");
                read_keys(&connection, &mut queue, &mut state, &quit);
            })
        };
        let tid = thread_id.recv().expect("the reader's thread id");
        // Let it reach its sleep, then count its wakes over a second.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let before = switches(&tid);
        std::thread::sleep(std::time::Duration::from_secs(1));
        let woke = switches(&tid) - before;
        assert!(
            woke <= 3,
            "the reader woke {woke} times in a second with nothing to read"
        );
        quit.store(true, Ordering::Relaxed);
        flags.wake();
        reader.join().expect("the reader ends");
    }
}
