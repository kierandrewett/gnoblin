//! The seat's figures in the session snapshot: where the pointer is on its output, what is under it and whose it is, the
//! keyboard's modifiers, and the counts the `session` object publishes.

use gnoblin_wayland_testkit::session;

use gnoblin_backend::InputEvent;
use gnoblin_types::{DeviceId, Point};
use gnoblin_wayland::{PointerOwner, PointerSurface, SessionSnapshot};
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

/// gnoblin #999: a parent that keeps a drag going outside its window states positions off the output. The pointer stays at the
/// output's edge on every side, with the other coordinate kept, as a relative move leaves it: read at no place it sat at the
/// layout's origin, which a resize that follows the pointer took for the pointer's place.
#[test]
fn a_pointer_moved_off_the_output_stays_on_its_edge_where_it_left() {
    let session = Session::start();
    session.run(|session| {
        let (width, height) = session.screen();
        let (x, y) = (width / 2, height / 2);
        let (last_x, last_y) = (width - 1, height - 1);
        let cases = [
            ("above", (x, -50), (x, 0)),
            ("below", (x, height + 70), (x, last_y)),
            ("left of", (-30, y), (0, y)),
            ("right of", (width + 90, y), (last_x, y)),
            ("above and left of", (-10, -400), (0, 0)),
            ("far below and right of", (width * 3, height * 3), (last_x, last_y)),
        ];
        let at_centre =
            |seat: &gnoblin_wayland::ObservedSeat| seat.pointer_x == f64::from(x) && seat.pointer_y == f64::from(y);
        for (what, off, edge) in cases {
            motion(session, Point { x, y });
            seat_is(session, at_centre);
            motion(session, Point { x: off.0, y: off.1 });
            let snapshot = seat_is(session, |seat| !at_centre(seat));
            let seat = snapshot.seat();
            assert_eq!(
                (seat.pointer_x, seat.pointer_y),
                (f64::from(edge.0), f64::from(edge.1)),
                "a pointer moved {what} the output stays on its edge"
            );
            assert!(!seat.pointer_output.is_empty(), "and is still on the output ({what})");
        }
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
