//! The seat's figures in the session snapshot: where the pointer is on its output, what is under it and whose it is, the
//! keyboard's modifiers, and the counts the `session` object publishes.

use std::sync::{Arc, Mutex};

use gnoblin_wayland_testkit::session;

use gnoblin_backend::InputEvent;
use gnoblin_types::{DeviceId, Point};
use gnoblin_wayland::{Hit, HitTester, HookOwner, PluginHooks, PointerOwner, PointerSurface, SessionSnapshot};
use session::plugin::Plugin;
use session::{Client, Handle, Session};

/// The evdev code of the left shift key.
const KEY_LEFTSHIFT: u32 = 42;

/// Moves the pointer to a position on the session's first output, as a device would.
fn motion(session: &Handle, at: Point) {
    let output = session.windows().outputs().first().copied().expect("an output");
    session.control.inject_input(InputEvent::PointerMotion {
        device: DeviceId::VIRTUAL,
        output,
        position: at,
    });
}

/// Waits for the seat to read as `check` says, so the test reads what the compositor published and not what it sent.
fn seat_is(session: &Handle, check: impl Fn(&gnoblin_wayland::ObservedSeat) -> bool) -> SessionSnapshot {
    session.wait_for(|snapshot| check(snapshot.seat()))
}

#[test]
fn the_pointer_over_a_client_window_reads_back_as_its_position_its_surface_and_its_application() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        client.map_window("org.gnoblin.Figures", "Figures");
        let snapshot = session.wait_for(|snapshot| snapshot.only().is_some_and(|window| window.mapped));
        let window = snapshot.only().expect("one window").geometry;
        let inside = Point {
            x: window.x + 40,
            y: window.y + 30,
        };

        motion(session, inside);
        let snapshot = seat_is(session, |seat| seat.surface == PointerSurface::Window);
        let seat = snapshot.seat();
        assert_eq!(
            (seat.pointer_x, seat.pointer_y),
            (f64::from(inside.x), f64::from(inside.y)),
            "the position is the one the device moved to, on the output's own origin"
        );
        assert!(!seat.pointer_output.is_empty(), "the output it is on is named");
        assert_eq!(seat.owner, PointerOwner::Client("org.gnoblin.Figures".to_owned()));

        // Off the window and still on the output, nothing is under it.
        let (width, height) = session.screen();
        let outside = Point {
            x: width - 5,
            y: height - 5,
        };
        motion(session, outside);
        let snapshot = seat_is(session, |seat| seat.surface == PointerSurface::None);
        let seat = snapshot.seat();
        assert_eq!(seat.owner, PointerOwner::None);
        assert_eq!(
            (seat.pointer_x, seat.pointer_y),
            (f64::from(outside.x), f64::from(outside.y))
        );
    });
}

#[test]
fn a_held_modifier_reads_back_until_it_is_released() {
    let session = Session::start();
    session.run(|session| {
        let key = |pressed: bool| {
            session.control.inject_input(InputEvent::Key {
                device: DeviceId::VIRTUAL,
                keycode: KEY_LEFTSHIFT,
                pressed,
            });
        };
        key(true);
        let snapshot = seat_is(session, |seat| seat.modifiers.contains(&"shift"));
        assert_eq!(snapshot.seat().modifiers, ["shift"]);
        key(false);
        let snapshot = seat_is(session, |seat| seat.modifiers.is_empty());
        assert!(snapshot.seat().modifiers.is_empty());
    });
}

#[test]
fn the_session_counts_its_clients_and_windows() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        client.map_window("org.gnoblin.Counted", "Counted");
        let snapshot = session.wait_for(|snapshot| snapshot.len() == 1 && snapshot.counts().clients >= 1);
        assert_eq!(snapshot.len(), 1);
        assert!(snapshot.counts().clients >= 1, "the client is counted");
        assert_eq!(snapshot.counts().popups, 0);
    });
}

/// A hit test that records the points it is asked about and answers for none of them.
struct Asked(Arc<Mutex<Vec<(f64, f64)>>>);

impl HitTester for Asked {
    fn hit(&self, x: f64, y: f64) -> Hit {
        self.0.lock().expect("the list of points").push((x, y));
        Hit::Default
    }
}

/// A pointer no device has placed is at the layout's corner by default and is over nothing. Reading the seat does not ask a hit
/// test about that corner: a hot corner that fires on each entry would fire for a pointer that was never near it.
#[test]
fn a_pointer_no_device_has_placed_is_over_nothing_and_no_hit_test_is_asked_about_its_corner() {
    let (plugin, tree) = Plugin::new();
    let hooks = PluginHooks::new();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let owner = HookOwner {
        generation: 1,
        plugin: "seat-figures-test".to_owned(),
        rank: 0,
        active: true,
    };
    hooks.add_hit_test(&owner, 0, Box::new(Asked(Arc::clone(&asked))));
    let session = Session::start_with_plugin_hooks(tree, hooks);
    session.run(move |session| {
        plugin.attach();
        // A client that connects makes the seat's figures stale, and the snapshot that counts it holds the figures read after it.
        let _client = Client::connect(session.socket());
        let snapshot = session.wait_for(|snapshot| snapshot.counts().clients >= 1);
        assert_eq!(snapshot.seat().surface, PointerSurface::None);
        assert_eq!(snapshot.seat().owner, PointerOwner::None);
        let before_any_motion = asked.lock().expect("the list of points").clone();
        assert!(
            before_any_motion.is_empty(),
            "reading the seat asked a hit test about a point the pointer was never at: {before_any_motion:?}"
        );

        // Once the pointer moves, the hit test hears about the place it moved to and no other.
        motion(session, Point { x: 40, y: 30 });
        seat_is(session, |seat| (seat.pointer_x, seat.pointer_y) == (40.0, 30.0));
        let points = asked.lock().expect("the list of points").clone();
        assert!(!points.is_empty(), "the motion reaches the hit test");
        assert!(
            points.iter().all(|point| *point == (40.0, 30.0)),
            "the hit test heard of a point other than where the pointer is: {points:?}"
        );
    });
}
