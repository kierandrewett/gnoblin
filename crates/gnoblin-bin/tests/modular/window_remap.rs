//! A window its client unmaps (it commits no buffer) and maps again, under the bundled plugins: the shipped binary with every
//! bundled plugin running and a real client. What is asserted is what the client is told (its configures, the keyboard's enter and
//! leave) and what the compositor's tree holds.

use crate::client_dnd::{bundled_session, placed};
use crate::desktop_windows::window_of;
use crate::support::{Mapper, STATE_ACTIVATED, scene};

/// The window geometry the client sets, inside a buffer with a shadow round it, as a toolkit that draws its own shadow does.
const GEOMETRY: (i32, i32, i32, i32) = (12, 5, 183, 97);
/// The client's buffer: the window geometry and the shadow.
const BUFFER: (i32, i32) = (215, 108);

/// gnoblin #726: a window that maps again is sized from what it committed, as at its first map. The compositor's record of what it
/// had published to the window's old node outlived the node, so the new node never had its size and std sized it 800 by 600, its size
/// for a window that committed none.
#[test]
fn a_window_that_maps_again_keeps_its_size() {
    let (_prefix, mut session) = bundled_session();
    let mut client = Mapper::connect(&session.wayland())
        .requesting_client_side()
        .with_window_geometry(GEOMETRY);
    client.map_window_sized("remap", "remap", BUFFER.0, BUFFER.1);
    let first = placed(&mut session, "remap");
    assert_eq!((first.width, first.height), (183.0, 97.0), "the first map");
    client.unmap_window(0);
    // The node fades out before it goes; a window that maps again while it fades keeps it.
    session.wait_for("the window's node goes", |session| scene(&session.ipc()).is_empty());
    let configured = client.configure_log(0).len();
    client.remap_window(0, "remap", "remap", BUFFER.0, BUFFER.1);
    session.wait_for("the window maps again with a size", |session| {
        window_of(session, "remap").is_some_and(|window| window.width > 0.0 && window.height > 0.0)
    });
    let again = window_of(&session, "remap").expect("the window");
    assert_eq!(
        (again.width, again.height),
        (183.0, 97.0),
        "the window's node after it mapped again"
    );
    placed(&mut session, "remap");
    client.roundtrip();
    assert!(
        client.configure_log(0)[configured..]
            .iter()
            .all(|(width, height, _)| (*width, *height) == (0, 0) || (*width, *height) == (183, 97)),
        "the window was configured to a size it never committed: {:?}",
        &client.configure_log(0)[configured..]
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// gnoblin #726: a window that unmaps loses the keyboard, so no key goes to a window nobody can see, and has it again when it maps:
/// at once while its node still fades out, and as a new window the focus policy answers once the node went.
#[test]
fn a_window_that_unmaps_loses_the_keyboard_and_has_it_again_when_it_maps() {
    let (_prefix, mut session) = bundled_session();
    let mut client = Mapper::connect(&session.wayland())
        .requesting_client_side()
        .with_window_geometry(GEOMETRY);
    let keys = client.keyboard();
    client.map_window_sized("remap", "remap", BUFFER.0, BUFFER.1);
    placed(&mut session, "remap");
    session.wait_for("the window has the keyboard", |_| {
        client.roundtrip();
        keys.holding() && client.states(0).contains(&STATE_ACTIVATED)
    });
    client.unmap_window(0);
    session.wait_for("the keyboard leaves the unmapped window", |_| {
        client.roundtrip();
        !keys.holding()
    });
    client.remap_window(0, "remap", "remap", BUFFER.0, BUFFER.1);
    session.wait_for(
        "the window that mapped again as it faded is activated and has the keyboard",
        |_| {
            client.roundtrip();
            keys.holding() && client.states(0).contains(&STATE_ACTIVATED)
        },
    );
    client.unmap_window(0);
    session.wait_for("the keyboard leaves the window unmapped again", |_| {
        client.roundtrip();
        !keys.holding()
    });
    session.wait_for("the window's node goes", |session| scene(&session.ipc()).is_empty());
    client.remap_window(0, "remap", "remap", BUFFER.0, BUFFER.1);
    session.wait_for(
        "the window that mapped again on a new node is activated and has the keyboard",
        |_| {
            client.roundtrip();
            keys.holding() && client.states(0).contains(&STATE_ACTIVATED)
        },
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}
