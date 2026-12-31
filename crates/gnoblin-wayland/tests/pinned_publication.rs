//! A plugin hears where the compositor put a node it pinned to a window's edges, in the frame that put it there.
//!
//! A node that keeps to the right and bottom edges of its window (`pin`) has its place worked out by the compositor from the size
//! the window shows, which it writes to the node's `x`, `y`, `width` and `height` as its own values. It works a pin out after the
//! frame's drain: the drain applies the transaction that wrote the pin, and the frame's wait for the clients takes the commit that
//! gives the window its size. So it makes the change after the batch the drain published. A change left for the next drain waits
//! for whatever turns the loop next, which a still session does once a second, and a plugin that placed its input by the node's
//! place worked from the place the node was written at for a second after it made the node.
//!
//! The session runs a real loop with its motion off, so after the window has settled nothing turns it but the clock. Each round
//! pins a node at another point of the second.
//!
//! # Failure modes
//!
//! 1. **The change waits for the next turn.** The plugin hears the place a second late, or at the next input. Covered by `a_node_pinned_to_the_right_and_bottom_edges_is_heard_at_its_place_in_the_frame_that_works_it_out`.

use gnoblin_wayland_testkit::session;

use std::thread;
use std::time::{Duration, Instant};

use gnoblin_render::transaction::TreeValue;
use gnoblin_types::NodeId;
use session::plugin::Plugin;
use session::{Client, Session};

/// The side of the square the plugin pins, in logical pixels.
const SIDE: f64 = 12.0;

/// The size the test client's window shows: `Client::map_window` draws a buffer this big.
const WINDOW: (f64, f64) = (200.0, 150.0);

/// How long the plugin may wait to hear a node's place. The frame that works it out publishes it before it ends, so this is a turn
/// of a busy machine; a change left for the next drain waits for the loop's next turn, which a node being made brings 200 ms later
/// and a still session a second later.
const HEARD_WITHIN: Duration = Duration::from_millis(100);

/// The square of round `round`.
fn square(round: u64) -> NodeId {
    NodeId::new(0x7200 + round)
}

#[test]
fn a_node_pinned_to_the_right_and_bottom_edges_is_heard_at_its_place_in_the_frame_that_works_it_out() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let seat = plugin.wait_seat_node();
        plugin.write(seat, &[("builtin_motion", TreeValue::Bool(false))]);
        let mut client = Client::connect(session.socket());
        let _window = client.map_window("org.gnoblin.Pinned", "Pinned");
        let window = plugin.wait_window_node();
        plugin.wait_placed(window);
        client.roundtrip();
        // The window's first frames are drawn, and nothing but the clock turns the loop from here.
        thread::sleep(Duration::from_millis(1_200));

        for round in 0..5 {
            // Another point of the second each time, so a node that waits for the clock's turn is caught by most rounds.
            thread::sleep(Duration::from_millis(230));
            let node = square(round);
            let started = Instant::now();
            plugin.create(
                "node",
                node,
                Some(window),
                &[
                    ("x", TreeValue::Double(0.0)),
                    ("y", TreeValue::Double(0.0)),
                    ("width", TreeValue::Double(SIDE)),
                    ("height", TreeValue::Double(SIDE)),
                    (
                        "pin",
                        TreeValue::ListText(vec!["right".to_owned(), "bottom".to_owned()]),
                    ),
                    ("pin_offset", TreeValue::ListDouble(vec![0.0; 4])),
                ],
            );
            plugin.wait_published(node, "x", &TreeValue::Double(WINDOW.0 - SIDE));
            let heard = started.elapsed();
            assert!(
                heard < HEARD_WITHIN,
                "round {round}: the plugin heard the place of its pinned square {heard:?} after writing the pin"
            );
            assert_eq!(
                plugin.published(node, "y"),
                Some(TreeValue::Double(WINDOW.1 - SIDE)),
                "round {round}: the square is on the bottom edge as it is on the right"
            );
        }
    });
}
