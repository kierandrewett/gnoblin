//! A window's client-side resize border: the part of its surface outside its window geometry that its input region holds, as a
//! toolkit that draws its own shadow and resize border keeps it. The shipped binary with every bundled plugin and real clients.

use crate::client_dnd::{bundled_session, placed};
use crate::screen_of;
use crate::support::native_plugin::{BTN_LEFT, Gnoblin, Pointer};
use crate::support::{Mapper, PointerLog};

/// The window geometry of the window with a border, inside its buffer: a 20 pixel shadow round it.
const GEOMETRY: (i32, i32, i32, i32) = (20, 20, 200, 150);
/// Its buffer: the window geometry and the shadow.
const BUFFER: (i32, i32) = (240, 190);
/// Its input region: the window geometry and a 10 pixel resize border, and not the outer 10 pixels of the shadow.
const INPUT: (i32, i32, i32, i32) = (10, 10, 220, 170);

/// The two clients: one large window under, and the window with a border over it.
struct Clients {
    under: Mapper,
    bordered: Mapper,
    under_log: PointerLog,
    bordered_log: PointerLog,
}

impl Clients {
    /// Moves the pointer to `at` and waits until it is over the window of the client `over` names (`true` for the window with
    /// the border), dispatching both clients meanwhile.
    fn move_onto(&mut self, session: &mut Gnoblin, pointer: &mut Pointer, at: (u32, u32), bordered: bool, what: &str) {
        pointer.move_to(at.0, at.1);
        let (log, surface) = if bordered {
            (self.bordered_log.clone(), self.bordered.window_surface(0))
        } else {
            (self.under_log.clone(), self.under.window_surface(0))
        };
        session.wait_for(what, |_| {
            self.under.roundtrip();
            self.bordered.roundtrip();
            log.surface() == surface
        });
    }
}

/// gnoblin #787: a pointer that comes from another window onto the resize border a client keeps outside its window geometry
/// enters the client's surface there, and a press there is the client's. Where the client's input region leaves the shadow out,
/// the window under it has the pointer.
#[test]
fn a_resize_border_outside_the_window_geometry_takes_the_pointer_from_outside_and_the_rest_of_the_shadow_does_not() {
    let (_prefix, mut session) = bundled_session();
    let (width, height) = screen_of(&session);
    let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));
    let mut under = Mapper::connect(&session.wayland()).requesting_client_side();
    let under_log = under.pointer();
    under.map_window_sized("under", "under", (width as i32) - 40, (height as i32) - 40);
    let below = placed(&mut session, "under");
    let mut bordered = Mapper::connect(&session.wayland())
        .requesting_client_side()
        .with_window_geometry(GEOMETRY);
    let bordered_log = bordered.pointer();
    bordered.map_window_sized("bordered", "bordered", BUFFER.0, BUFFER.1);
    bordered.input_region(0, &[INPUT]);
    let window = placed(&mut session, "bordered");
    let mut clients = Clients {
        under,
        bordered,
        under_log,
        bordered_log,
    };

    // The left side: the plugin places the second window at the bottom right, against the screen's right edge.
    let y = (window.y + window.height / 2.0) as u32;
    let away = (window.x - 60.0) as u32;
    let border = (window.x - 5.0) as u32;
    let shadow = (window.x - 15.0) as u32;
    assert!(
        below.x < f64::from(away)
            && window.x < below.x + below.width
            && below.y < f64::from(y)
            && f64::from(y) < below.y + below.height,
        "the window under lies under the border, the shadow and the point away from them: {below:?}, {window:?}"
    );

    clients.move_onto(
        &mut session,
        &mut pointer,
        (away, y),
        false,
        "the window under has the pointer away from the border",
    );
    clients.move_onto(
        &mut session,
        &mut pointer,
        (shadow, y),
        false,
        "the window under keeps the pointer over the shadow outside the input region",
    );
    clients.move_onto(
        &mut session,
        &mut pointer,
        (border, y),
        true,
        "the window with the border has the pointer over its border, coming from outside it",
    );
    clients.move_onto(
        &mut session,
        &mut pointer,
        (shadow, y),
        false,
        "the window under has the pointer back over the shadow outside the input region",
    );
    clients.move_onto(
        &mut session,
        &mut pointer,
        (border, y),
        true,
        "the border has the pointer again",
    );
    let presses = clients.bordered_log.presses();
    pointer.button(BTN_LEFT, true);
    session.wait_for("the press on the border is the bordered window's", |_| {
        clients.under.roundtrip();
        clients.bordered.roundtrip();
        clients.bordered_log.presses() > presses
    });
    pointer.button(BTN_LEFT, false);
    assert!(session.exited().is_none(), "{}", session.log_text());
}
