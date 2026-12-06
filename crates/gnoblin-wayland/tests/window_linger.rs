//! A closed window the plugin keeps for its close animation (`window.linger_ms`), in a real session: the client destroys
//! its window, the node stays with `closed` true and draws the window's last picture where the plugin puts it, and it goes
//! at the plugin's `release`, when its time is up, when the plugin host lets go of the tree, or when the session locks.

use gnoblin_wayland_testkit::session;

use std::thread;
use std::time::{Duration, Instant};

use gnoblin_render::transaction::TreeValue;
use gnoblin_types::NodeId;
use gnoblin_wayland_testkit::session::noops::Locked;
use session::plugin::Plugin;
use session::{Client, Handle, Session, TIMEOUT, Window};
use wayland_protocols::ext::session_lock::v1::client::ext_session_lock_manager_v1;

/// The window's colour as `wl_shm` stores it (blue, green, red, alpha), and as a screenshot reads it (red, green, blue,
/// alpha).
const RED_BGRA: [u8; 4] = [0, 0, 255, 255];
const RED: [u8; 4] = [255, 0, 0, 255];

/// Where the plugin puts the window, and a point inside it.
const PLACE: [f64; 4] = [100.0, 100.0, 200.0, 150.0];
const INSIDE: (i32, i32) = (150, 150);

/// Maps a red window, has the plugin place it and ask it to linger for `linger_ms`, and waits until the output shows it.
/// Answers the window's node, the client and its window.
fn red_window(session: &Handle, plugin: &Plugin, linger_ms: i64) -> (NodeId, Client, Window) {
    plugin.attach();
    let mut client = Client::connect(session.socket());
    let window = client.map_solid_window("org.gnoblin.Linger", "Linger", (200, 150), RED_BGRA);
    let node = plugin.wait_window_node();
    plugin.write(
        node,
        &[
            ("x", TreeValue::Double(PLACE[0])),
            ("y", TreeValue::Double(PLACE[1])),
            ("width", TreeValue::Double(PLACE[2])),
            ("height", TreeValue::Double(PLACE[3])),
            ("linger_ms", TreeValue::Int(linger_ms)),
        ],
    );
    session.wait_for_pixel(INSIDE.0, INSIDE.1, RED);
    (node, client, window)
}

#[test]
fn a_closed_window_that_lingers_keeps_its_picture_where_the_plugin_puts_it_until_released() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        let (node, mut client, window) = red_window(session, &plugin, 10_000);
        client.destroy(window);
        plugin.wait_published(node, "closed", &TreeValue::Bool(true));

        // Longer than any fade of the compositor's own: the node and its picture are still there.
        thread::sleep(Duration::from_millis(600));
        assert_eq!(
            session.probe(INSIDE.0, INSIDE.1),
            RED,
            "the node draws the window's last picture"
        );

        // The plugin animates the node as it likes: here it moves it.
        plugin.write(node, &[("x", TreeValue::Double(400.0))]);
        session.wait_for_pixel(INSIDE.0 + 300, INSIDE.1, RED);

        plugin.call(node, "release");
        plugin.wait_destroyed(node);
        let deadline = Instant::now() + TIMEOUT;
        while session.probe(INSIDE.0 + 300, INSIDE.1) == RED {
            assert!(
                Instant::now() < deadline,
                "the released window's picture stays on the output"
            );
            thread::sleep(Duration::from_millis(5));
        }
    });
}

#[test]
fn a_lingering_window_the_plugin_never_releases_goes_when_its_time_is_up() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        let (node, mut client, window) = red_window(session, &plugin, 600);
        let closed_at = Instant::now();
        client.destroy(window);
        plugin.wait_published(node, "closed", &TreeValue::Bool(true));
        plugin.wait_destroyed(node);
        // The composer's clock may count the idle stretch before the destroy's turn (at most 100 ms), never more.
        assert!(
            closed_at.elapsed() >= Duration::from_millis(450),
            "the window went after {:?}, before its 600 ms were up",
            closed_at.elapsed()
        );
    });
}

#[test]
fn a_lingering_window_goes_when_the_plugin_host_lets_go_of_the_tree() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        let (node, mut client, window) = red_window(session, &plugin, 10_000);
        client.destroy(window);
        plugin.wait_published(node, "closed", &TreeValue::Bool(true));
        plugin.detach();
        plugin.wait_destroyed(node);
    });
}

#[test]
fn a_lingering_window_goes_when_the_session_locks() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        let (node, mut client, window) = red_window(session, &plugin, 10_000);
        client.destroy(window);
        plugin.wait_published(node, "closed", &TreeValue::Bool(true));

        let mut locker = Client::connect(session.socket());
        let manager: ext_session_lock_manager_v1::ExtSessionLockManagerV1 = locker
            .globals
            .bind(&locker.qh, 1..=1, ())
            .expect("the session advertises ext_session_lock_manager_v1");
        // The session stops being unlocked as the lock is asked for: the window goes before the lock covers the output.
        let _lock = manager.lock(&locker.qh, Locked::default());
        locker.roundtrip();
        plugin.wait_destroyed(node);
    });
}
