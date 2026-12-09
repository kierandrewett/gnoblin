//! The devkit link against the real compositor: what a devkit is shown through a session lock, and a headless session with
//! no devkit.
//!
//! The session is [`gnoblin_compositor::Compositor::run`] on a headless backend handed this test's end of a link pair
//! (`SessionConfig::devkit_link`), so the test is the devkit: it says its hello with no GPU formats, reads every frame from
//! its memory file and answers it shown. A frame the devkit has not answered holds the output's next one back, so the test
//! knows the lock state each frame was drawn in: it reads the state (the session object's `lock_state`) while it holds the
//! last frame, and only then answers it. The desktop is one client window filled with a colour nothing else draws; the lock
//! screen is a real `ext_session_lock_v1` client whose lock surfaces are filled with another.
//!
//! What is proven here:
//!
//! 1. **Locking.** While the devkit holds the desktop's last frame nothing can prove the cover, so the session stays
//!    `covering` and the lock screen hears no `locked`; the frame drawn once it is answered has no desktop pixel.
//! 2. **Locked.** The lock screen draws again once it heard `locked`; that frame shows it and no desktop pixel.
//! 3. **CoverFailed.** The lock screen is killed while locked: the session is `failsafe`, the window keeps drawing under
//!    the cover, and the frames a layout change makes the session draw (a hotplugged output) have no desktop pixel.
//! 4. **Unlocking.** The reveal completes in the loop turn of the owner's unlock (`session_lock.rs`, `Effect::Reveal`), so
//!    no frame is drawn while `Unlocking`: the frame after the unlock is drawn `unlocked`, and every frame drawn before it
//!    has no desktop pixel.
//! 5. **No link.** A headless session with no devkit draws as before: its windows reach the IPC capture of the composed
//!    frame and of the frame as the display shows it, and a new buffer reaches the next capture, so nothing waits for a
//!    devkit.
//! 6. **A resize while Locked.** The output is resized the way the devkit resizes it (`output apply`) and nothing else
//!    happens: no input, no lock screen commit. The next frame is still drawn, at the new size, and shows only the bare
//!    cover (the lock surface's buffer is for the old size); once the lock screen answers the new configure, its frame
//!    fills the new size. This is a real monitor's mode change or a hotplug while locked as much as a devkit window.
//! 7. **A resize while Locking.** Before the cover is presented, the output is resized: the frame that proves the cover
//!    is drawn at the new size with no desktop pixel, and the lock completes on it.

mod support;

use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::fs::FileExt as _;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use gnoblin_client::unix::UnixTransport;
use gnoblin_compositor::OutputTap;
use gnoblin_proto::devkit_link::{self, Buffer, Frame, ToDevkit, ToSession};
use support::{Client, Session, TIMEOUT, Window, wait_for};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_buffer, wl_compositor, wl_output, wl_registry, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{Connection as WaylandConnection, Dispatch, EventQueue, Proxy as _, QueueHandle};
use wayland_protocols::ext::session_lock::v1::client::ext_session_lock_manager_v1::ExtSessionLockManagerV1;
use wayland_protocols::ext::session_lock::v1::client::ext_session_lock_surface_v1::{self, ExtSessionLockSurfaceV1};
use wayland_protocols::ext::session_lock::v1::client::ext_session_lock_v1::{self, ExtSessionLockV1};

/// The desktop window's colour, `wl_shm` ARGB8888, and the red, green and blue a frame holds for it.
const WINDOW: u32 = 0xFF_FF_00_FF;
const WINDOW_RGB: [u8; 3] = [0xFF, 0x00, 0xFF];
/// The lock screen's colour.
const LOCK: u32 = 0xFF_00_C0_00;
const LOCK_RGB: [u8; 3] = [0x00, 0xC0, 0x00];
/// A second colour for the desktop window, for the session with no link.
const REPAINT: u32 = 0xFF_00_40_FF;
const REPAINT_RGB: [u8; 3] = [0x00, 0x40, 0xFF];
/// The window's size: larger than a cursor, smaller than the output.
const WINDOW_SIZE: (i32, i32) = (400, 300);
/// How long the test waits to be sure no frame comes.
const QUIET: Duration = Duration::from_millis(700);
/// The cover's colour.
const COVER_RGB: [u8; 3] = [0x00, 0x00, 0x00];
/// How many pixels of a covered frame may be neither the cover nor the lock screen: the session's cursor, which every
/// frame carries.
const CURSOR_PIXELS: usize = 64 * 64;
/// The size a resize test gives the output; the headless output starts at 1024x768.
const RESIZED: (u32, u32) = (800, 600);

// ---- the devkit -------------------------------------------------------------------------------------------------------

/// One frame the session sent, with its pixels and the lock state the session was in when it drew it.
struct Shown {
    frame: Frame,
    /// Rows of red, green, blue and alpha.
    pixels: Vec<u8>,
    /// `lock_state` read while the frame before this one was held, or `unread` for a frame nothing was held before.
    drawn_in: String,
}

impl Shown {
    /// How many pixels are `rgb`.
    fn count(&self, rgb: [u8; 3]) -> usize {
        let Buffer::Memory { stride } = self.frame.buffer else {
            unreachable!("the devkit imports no GPU buffer, so every frame is in memory")
        };
        let row = usize::try_from(self.frame.width).expect("a width") * 4;
        self.pixels
            .chunks(usize::try_from(stride).expect("a stride"))
            .map(|line| {
                line[..row]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|pixel| pixel[..3] == rgb)
                    .count()
            })
            .sum()
    }

    /// Asserts the frame holds no pixel of the desktop window.
    #[track_caller]
    fn has_no_desktop_pixel(&self, when: &str) {
        let leaked = self.count(WINDOW_RGB);
        assert_eq!(
            leaked, 0,
            "{when}: frame {} of {} ({}x{}, drawn {}) shows {leaked} pixels of the desktop window",
            self.frame.sequence, self.frame.connector, self.frame.width, self.frame.height, self.drawn_in
        );
    }

    /// Asserts the frame is `size` and shows only the cover and the lock screen (and the cursor), so no desktop pixel.
    #[track_caller]
    fn is_only_the_lock_scene(&self, when: &str, size: (u32, u32)) {
        assert_eq!(
            (self.frame.width, self.frame.height),
            size,
            "{when}: frame {} was drawn at the wrong size",
            self.frame.sequence
        );
        self.has_no_desktop_pixel(when);
        let total = usize::try_from(self.frame.width * self.frame.height).expect("a size");
        let scene = self.count(COVER_RGB) + self.count(LOCK_RGB);
        assert!(
            total - scene <= CURSOR_PIXELS,
            "{when}: {} pixels of frame {} are neither the cover nor the lock screen",
            total - scene,
            self.frame.sequence
        );
    }
}

/// The devkit's end of the link.
struct Devkit {
    link: UnixStream,
}

impl Devkit {
    fn new(link: OwnedFd) -> Devkit {
        let link = UnixStream::from(link);
        link.set_read_timeout(Some(Duration::from_millis(50)))
            .expect("a read timeout");
        Devkit { link }
    }

    /// The next frame within `within`, answering the session's hello on the way; `None` when none came.
    fn next_within(&self, within: Duration, drawn_in: &str) -> Option<Shown> {
        let deadline = Instant::now() + within;
        let mut buffer = [0u8; devkit_link::MAX_MESSAGE];
        loop {
            match devkit_link::receive(&self.link, &mut buffer) {
                Ok(Some(received)) => {
                    match ToDevkit::decode(&buffer[..received.length]).expect("a message the link knows") {
                        ToDevkit::Hello => self.send(&ToSession::Hello {
                            formats: Vec::new(),
                            waits_on_fence: false,
                        }),
                        ToDevkit::Frame(frame) => {
                            let file = std::fs::File::from(received.fd.expect("a frame carries its memory file"));
                            let Buffer::Memory { stride } = frame.buffer else {
                                panic!("a GPU buffer for a devkit that imports none: {frame:?}")
                            };
                            let mut pixels = vec![0u8; usize::try_from(stride * frame.height).expect("a size")];
                            file.read_exact_at(&mut pixels, 0).expect("the frame's pixels");
                            return Some(Shown {
                                frame,
                                pixels,
                                drawn_in: drawn_in.to_owned(),
                            });
                        }
                    }
                }
                Ok(None) => panic!("the session closed the link"),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(error) => panic!("the link failed: {error}"),
            }
            if Instant::now() >= deadline {
                return None;
            }
        }
    }

    /// The next frame, which must come.
    #[track_caller]
    fn next(&self, drawn_in: &str) -> Shown {
        self.next_within(TIMEOUT, drawn_in)
            .unwrap_or_else(|| panic!("no frame came (the session was {drawn_in})"))
    }

    /// Answers `shown` shown, so the output's next frame may come.
    fn answer(&self, shown: &Shown) {
        self.send(&ToSession::Shown {
            connector: shown.frame.connector.clone(),
            sequence: shown.frame.sequence,
        });
    }

    /// Reads the lock state while `held` is held, answers it and returns the output's next frame within `within`, which
    /// was drawn in that state: nothing else changes the lock between the read and the draw.
    fn step_within(&self, session: &Session, held: &Shown, within: Duration) -> Option<Shown> {
        let state = lock_state(session);
        self.answer(held);
        self.next_within(within, &state)
    }

    /// Answers frames until one holds `rgb`, checking each frame drawn while the session was not unlocked has no desktop
    /// pixel, and returns that frame unanswered.
    #[track_caller]
    fn until_shown(&self, session: &Session, mut held: Shown, rgb: [u8; 3], pump: &mut dyn FnMut()) -> Shown {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if held.drawn_in != "unlocked" && held.drawn_in != "unread" {
                held.has_no_desktop_pixel("a covered session");
            }
            if held.count(rgb) > 0 {
                return held;
            }
            assert!(
                Instant::now() < deadline,
                "no frame showed {rgb:?}; the last was drawn {}",
                held.drawn_in
            );
            pump();
            let state = lock_state(session);
            self.answer(&held);
            // Nothing new may be drawn yet: the clients are read meanwhile, and the next frame is drawn in `state`.
            held = loop {
                if let Some(next) = self.next_within(Duration::from_millis(200), &state) {
                    break next;
                }
                assert!(
                    Instant::now() < deadline,
                    "no frame showed {rgb:?}; the last was drawn {state}"
                );
                pump();
            };
        }
    }

    fn send(&self, message: &ToSession) {
        devkit_link::send(self.link.as_fd(), &message.encode(), None).expect("the link writes");
    }
}

/// A session shown in this test's devkit, with a tap to hotplug its outputs.
fn linked_session() -> (Session, Devkit, OutputTap) {
    let (ours, theirs) = devkit_link::pair().expect("a link pair");
    let outputs = OutputTap::new();
    let tap = outputs.clone();
    let session = Session::start_configured(None, move |config| {
        config.devkit_link = Some(theirs);
        config.output_tap = Some(tap);
    });
    (session, Devkit::new(ours), outputs)
}

/// What the session object says of the lock: `unlocked`, `covering` (`Locking` or `Unlocking`), `locked` or `failsafe`.
fn lock_state(session: &Session) -> String {
    let listed = session.ctl(&["session", "list"]).ok().out;
    let at = listed
        .find("lock_state=")
        .unwrap_or_else(|| panic!("the session object has no lock_state: {listed}"))
        + "lock_state=".len();
    listed[at..]
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .trim_matches('"')
        .to_owned()
}

/// The desktop: one window filled with [`WINDOW`].
fn desktop(session: &Session) -> (Client, Window) {
    let mut client = Client::connect(session.wayland());
    let window = client.create_window("org.example.desktop", "Desktop");
    client.attach_filled(&window, WINDOW_SIZE.0, WINDOW_SIZE.1, WINDOW);
    (client, window)
}

/// The session up to a frame that shows the desktop window, held.
fn desktop_shown(session: &Session, devkit: &Devkit) -> Shown {
    let first = devkit.next("unread");
    let held = devkit.until_shown(session, first, WINDOW_RGB, &mut || {});
    assert_eq!(lock_state(session), "unlocked");
    held
}

/// Locks through Locking (proven while the devkit holds `held`) to a frame drawn while Locked that shows the lock screen,
/// held.
fn locked(session: &Session, devkit: &Devkit, screen: &mut LockScreen, held: Shown) -> Shown {
    screen.lock();
    // The devkit has not shown the desktop's frame, so no frame can prove the cover: the session waits in Locking.
    std::thread::sleep(QUIET);
    screen.roundtrip();
    assert!(!screen.app.locked, "locked was sent before a frame proved the cover");
    assert_eq!(lock_state(session), "covering", "the session is Locking");
    let locking = devkit
        .step_within(session, &held, TIMEOUT)
        .expect("the frame that proves the cover");
    assert_eq!(locking.drawn_in, "covering");
    locking.has_no_desktop_pixel("Locking");

    wait_for("the lock screen hears locked", || {
        screen.roundtrip();
        screen.app.locked.then_some(())
    });
    assert_eq!(lock_state(session), "locked");
    // The lock screen draws again, as it does for each key its entry takes: that frame is drawn Locked.
    screen.redraw();
    let shown = devkit
        .step_within(session, &locking, TIMEOUT)
        .expect("the lock screen's next frame");
    assert_eq!(shown.drawn_in, "locked");
    shown.has_no_desktop_pixel("Locked");
    assert!(
        shown.count(LOCK_RGB) > 0,
        "the frame drawn while Locked does not show the lock screen"
    );
    shown
}

#[test]
fn link_frames_show_no_desktop_pixel_while_locking_locked_and_after_the_lock_screen_died() {
    let (session, devkit, outputs) = linked_session();
    let (mut client, window) = desktop(&session);
    let held = desktop_shown(&session, &devkit);
    let mut screen = LockScreen::connect(session.wayland());
    let held = locked(&session, &devkit, &mut screen, held);

    // The lock screen is killed while locked: the cover stays and nothing owns the lock.
    drop(screen);
    wait_for("the session is failsafe", || {
        (lock_state(&session) == "failsafe").then_some(())
    });
    // The window draws again under the cover.
    client.attach_filled(&window, WINDOW_SIZE.0, WINDOW_SIZE.1, WINDOW);
    if let Some(next) = devkit.step_within(&session, &held, QUIET) {
        assert_eq!(next.drawn_in, "failsafe");
        next.has_no_desktop_pixel("CoverFailed, after the window drew");
        devkit.answer(&next);
    }
    // A layout change has the session cover every output anew while it stays failsafe.
    assert!(outputs.connect("DEVKIT-2", 640, 480), "a second output");
    let mut failsafe = 0;
    let mut connectors = Vec::new();
    while let Some(next) = devkit.next_within(Duration::from_secs(2), "failsafe") {
        assert_eq!(
            lock_state(&session),
            "failsafe",
            "the hotplug took the session out of CoverFailed"
        );
        next.has_no_desktop_pixel("CoverFailed, after an output was connected");
        failsafe += 1;
        connectors.push(next.frame.connector.clone());
        devkit.answer(&next);
    }
    assert!(
        failsafe > 0,
        "the session drew no frame for the new layout while failsafe"
    );
    assert!(
        connectors.iter().any(|connector| connector == "DEVKIT-2"),
        "the hotplugged output never sent a frame: {connectors:?}"
    );
}

#[test]
fn link_frames_show_no_desktop_pixel_until_the_owner_unlocks() {
    let (session, devkit, _outputs) = linked_session();
    let (_client, _window) = desktop(&session);
    let held = desktop_shown(&session, &devkit);
    let mut screen = LockScreen::connect(session.wayland());
    let held = locked(&session, &devkit, &mut screen, held);

    screen.unlock();
    // The reveal completes in the turn of the unlock, so Unlocking lasts no frame: the next one is drawn unlocked.
    let next = devkit
        .step_within(&session, &held, TIMEOUT)
        .expect("a frame after the unlock");
    assert_eq!(next.drawn_in, "unlocked", "a frame was drawn while Unlocking");
    let back = devkit.until_shown(&session, next, WINDOW_RGB, &mut || screen.roundtrip());
    assert_eq!(back.drawn_in, "unlocked");
}

/// Resizes the session's only output the way the devkit does (`output apply`), and waits until the output says so.
fn resize(session: &Session, (width, height): (u32, u32)) {
    let id: u64 = wait_for("an output is listed", || {
        let list = session.ctl(&["output", "list"]).ok();
        list.out
            .lines()
            .next()
            .and_then(|line| line.split('\t').next())
            .and_then(|id| id.parse().ok())
    });
    let mode = format!("mode={width}x{height}@60");
    let apply = session.ctl(&["output", "call", &id.to_string(), "apply", &mode]);
    assert_eq!(apply.code, 0, "the mode is served: {}", apply.err);
    let wanted = format!("{width}x{height}");
    wait_for("the new mode", || {
        let mode = session.ctl(&["output", "get", &id.to_string(), "mode"]).ok().out;
        mode.trim().trim_matches('"').starts_with(&wanted).then_some(())
    });
}

#[test]
fn a_resize_while_locked_draws_only_the_lock_scene_at_the_new_size_without_input() {
    let (session, devkit, _outputs) = linked_session();
    let (_client, _window) = desktop(&session);
    let held = desktop_shown(&session, &devkit);
    let mut screen = LockScreen::connect(session.wayland());
    let held = locked(&session, &devkit, &mut screen, held);

    // Nothing but the resize: no input, and the lock screen reads nothing, so it has not committed for the new size.
    resize(&session, RESIZED);
    let first = devkit
        .step_within(&session, &held, TIMEOUT)
        .expect("no frame came after the resize: the cover was not drawn at the new size");
    assert_eq!(first.drawn_in, "locked");
    first.is_only_the_lock_scene("the first frame after a resize while Locked", RESIZED);
    assert_eq!(
        first.count(LOCK_RGB),
        0,
        "the lock surface's buffer for the old size was stretched over the new one"
    );

    // The lock screen answers the configure for the new size, and its frame fills the output.
    let shown = devkit.until_shown(&session, first, LOCK_RGB, &mut || screen.roundtrip());
    assert_eq!(shown.drawn_in, "locked");
    shown.is_only_the_lock_scene("the lock screen at the new size", RESIZED);
    let size = screen.surfaces.first().and_then(|surface| surface.size);
    assert_eq!(
        size,
        Some((800, 600)),
        "the lock surface was configured to the new size"
    );
}

#[test]
fn a_resize_while_locking_shows_no_desktop_pixel() {
    let (session, devkit, _outputs) = linked_session();
    let (_client, _window) = desktop(&session);
    let held = desktop_shown(&session, &devkit);
    let mut screen = LockScreen::connect(session.wayland());
    screen.lock();
    // The devkit holds the desktop's frame, so the cover is not presented yet: the session is Locking.
    std::thread::sleep(QUIET);
    screen.roundtrip();
    assert!(!screen.app.locked, "locked was sent before a frame proved the cover");
    assert_eq!(lock_state(&session), "covering", "the session is Locking");

    resize(&session, RESIZED);
    let locking = devkit
        .step_within(&session, &held, TIMEOUT)
        .expect("the frame that proves the cover");
    assert_eq!(locking.drawn_in, "covering");
    locking.is_only_the_lock_scene("the first frame after a resize while Locking", RESIZED);
    // The lock screen committed its surfaces for the old size when it asked for the lock; that buffer is not stretched
    // over the new size.
    assert_eq!(
        locking.count(LOCK_RGB),
        0,
        "the lock surface's buffer for the old size was stretched over the new one"
    );

    // The cover at the new size proves the lock, and the lock screen, configured to the new size, then fills the output.
    wait_for("the lock screen hears locked", || {
        screen.roundtrip();
        screen.app.locked.then_some(())
    });
    let shown = devkit.until_shown(&session, locking, LOCK_RGB, &mut || screen.roundtrip());
    shown.is_only_the_lock_scene("the lock screen after a resize while Locking", RESIZED);
    let size = screen.surfaces.first().and_then(|surface| surface.size);
    assert_eq!(
        size,
        Some((800, 600)),
        "the lock surface was configured to the new size"
    );
}

#[test]
fn a_headless_session_with_no_link_draws_and_captures_as_before() {
    let session = Session::start();
    let (mut client, window) = desktop(&session);
    let mut ipc = gnoblin_client::Client::connect(
        UnixTransport::connect(session.socket()).expect("the session is listening"),
        gnoblin_compositor::version(),
    )
    .expect("the session accepts this build");
    wait_for("the composed frame shows the window", || {
        (png_count(&ipc.capture_screen().expect("a capture"), WINDOW_RGB) > 0).then_some(())
    });
    wait_for("the frame the display shows has the window", || {
        (png_count(&ipc.capture_screen_display().expect("a capture"), WINDOW_RGB) > 0).then_some(())
    });
    // Nothing waits for a devkit: the next buffer reaches the screen too.
    client.attach_filled(&window, WINDOW_SIZE.0, WINDOW_SIZE.1, REPAINT);
    wait_for("the display shows the new buffer", || {
        let picture = ipc.capture_screen_display().expect("a capture");
        (png_count(&picture, REPAINT_RGB) > 0 && png_count(&picture, WINDOW_RGB) == 0).then_some(())
    });
    session.stop().expect("the session stops cleanly");
}

/// How many pixels of a PNG are `rgb`.
fn png_count(png: &[u8], rgb: [u8; 3]) -> usize {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().expect("a PNG");
    let mut pixels = vec![0u8; reader.output_buffer_size().expect("a size")];
    let info = reader.next_frame(&mut pixels).expect("the PNG's pixels");
    let channels = match info.color_type {
        png::ColorType::Rgba => 4,
        png::ColorType::Rgb => 3,
        other => panic!("a capture in {other:?}"),
    };
    pixels[..info.buffer_size()]
        .chunks_exact(channels)
        .filter(|pixel| pixel[..3] == rgb)
        .count()
}

// ---- the lock screen ------------------------------------------------------------------------------------------------

/// A lock screen as a real one is: `ext_session_lock_v1` with a lock surface on every output, each filled with [`LOCK`]
/// at the size it was configured to.
struct LockScreen {
    _connection: WaylandConnection,
    queue: EventQueue<LockApp>,
    qh: QueueHandle<LockApp>,
    app: LockApp,
    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    manager: ExtSessionLockManagerV1,
    outputs: Vec<wl_output::WlOutput>,
    lock: Option<ExtSessionLockV1>,
    surfaces: Vec<LockSurface>,
}

/// One lock surface, and the size it was last configured to.
struct LockSurface {
    surface: wl_surface::WlSurface,
    lock_surface: ExtSessionLockSurfaceV1,
    size: Option<(i32, i32)>,
}

#[derive(Default)]
struct LockApp {
    locked: bool,
    /// Configures not answered yet: the lock surface, its serial and size.
    configures: Vec<(ExtSessionLockSurfaceV1, u32, u32, u32)>,
}

impl LockScreen {
    fn connect(socket: &Path) -> LockScreen {
        let stream = UnixStream::connect(socket).expect("the session is listening");
        let connection = WaylandConnection::from_socket(stream).expect("a client connection");
        let (globals, queue) = registry_queue_init::<LockApp>(&connection).expect("the global list");
        let qh = queue.handle();
        let compositor = globals.bind(&qh, 4..=4, ()).expect("wl_compositor");
        let shm = globals.bind(&qh, 1..=1, ()).expect("wl_shm");
        let manager = globals.bind(&qh, 1..=1, ()).expect("ext_session_lock_manager_v1");
        let outputs: Vec<(u32, u32)> = globals.contents().with_list(|list| {
            list.iter()
                .filter(|global| global.interface == "wl_output")
                .map(|global| (global.name, global.version.min(4)))
                .collect()
        });
        let outputs = outputs
            .into_iter()
            .map(|(name, version)| globals.registry().bind(name, version, &qh, ()))
            .collect();
        LockScreen {
            _connection: connection,
            queue,
            qh,
            app: LockApp::default(),
            compositor,
            shm,
            manager,
            outputs,
            lock: None,
            surfaces: Vec::new(),
        }
    }

    /// Asks for the lock and makes a lock surface on every output, as a lock screen does at once.
    fn lock(&mut self) {
        let lock = self.manager.lock(&self.qh, ());
        for output in &self.outputs {
            let surface = self.compositor.create_surface(&self.qh, ());
            let lock_surface = lock.get_lock_surface(&surface, output, &self.qh, ());
            self.surfaces.push(LockSurface {
                surface,
                lock_surface,
                size: None,
            });
        }
        self.lock = Some(lock);
        self.roundtrip();
    }

    /// Unlocks as the owner does once its user typed the password.
    fn unlock(&mut self) {
        self.lock.take().expect("a lock").unlock_and_destroy();
        self.roundtrip();
    }

    /// Reads what the session sent and draws every lock surface it configured.
    fn roundtrip(&mut self) {
        self.queue
            .roundtrip(&mut self.app)
            .expect("the lock screen's round trip");
        for (lock_surface, serial, width, height) in std::mem::take(&mut self.app.configures) {
            lock_surface.ack_configure(serial);
            let size = (
                i32::try_from(width).expect("a width"),
                i32::try_from(height).expect("a height"),
            );
            if let Some(entry) = self
                .surfaces
                .iter_mut()
                .find(|entry| entry.lock_surface == lock_surface)
            {
                entry.size = Some(size);
                draw(&self.shm, &self.qh, &entry.surface, size);
            }
        }
        self.queue
            .roundtrip(&mut self.app)
            .expect("the lock screen's round trip");
    }

    /// Draws every configured lock surface again, as a lock screen does when its entry changes.
    fn redraw(&mut self) {
        for LockSurface { surface, size, .. } in &self.surfaces {
            if let Some(size) = *size {
                draw(&self.shm, &self.qh, surface, size);
            }
        }
        self.queue
            .roundtrip(&mut self.app)
            .expect("the lock screen's round trip");
    }
}

/// Commits a buffer of `size` filled with [`LOCK`] to `surface`.
fn draw(shm: &wl_shm::WlShm, qh: &QueueHandle<LockApp>, surface: &wl_surface::WlSurface, (width, height): (i32, i32)) {
    let mut file = tempfile::tempfile().expect("a shared memory file");
    let pixels = LOCK
        .to_le_bytes()
        .repeat(usize::try_from(width * height).expect("a size"));
    std::io::Write::write_all(&mut file, &pixels).expect("the lock screen's pixels");
    let pool = shm.create_pool(file.as_fd(), width * height * 4, qh, ());
    let buffer = pool.create_buffer(0, width, height, width * 4, wl_shm::Format::Argb8888, qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.damage_buffer(0, 0, width, height);
    surface.commit();
}

wayland_client::delegate_noop!(LockApp: ignore wl_compositor::WlCompositor);
wayland_client::delegate_noop!(LockApp: ignore wl_surface::WlSurface);
wayland_client::delegate_noop!(LockApp: ignore wl_shm::WlShm);
wayland_client::delegate_noop!(LockApp: ignore wl_shm_pool::WlShmPool);
wayland_client::delegate_noop!(LockApp: ignore wl_buffer::WlBuffer);
wayland_client::delegate_noop!(LockApp: ignore wl_output::WlOutput);
wayland_client::delegate_noop!(LockApp: ignore ExtSessionLockManagerV1);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for LockApp {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &WaylandConnection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtSessionLockV1, ()> for LockApp {
    fn event(
        app: &mut Self,
        _: &ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        _: &(),
        _: &WaylandConnection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_v1::Event::Locked = event {
            app.locked = true;
        }
    }
}

impl Dispatch<ExtSessionLockSurfaceV1, ()> for LockApp {
    fn event(
        app: &mut Self,
        lock_surface: &ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        _: &(),
        _: &WaylandConnection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure { serial, width, height } = event {
            app.configures
                .retain(|(known, ..)| known.id().protocol_id() != lock_surface.id().protocol_id());
            app.configures.push((lock_surface.clone(), serial, width, height));
        }
    }
}
