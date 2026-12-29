//! A closed window the plugin keeps for its close animation (`window.linger_ms`), in a real session: the client closes its
//! window, by destroying it, by unmapping it and then destroying it, or by exiting, the node stays with `closed` true and
//! draws the window's last picture where the plugin puts it, and it goes at the plugin's `release`, when its time is up,
//! when the plugin host lets go of the tree, or when the session locks.

use gnoblin_wayland_testkit::session;

use std::thread;
use std::time::{Duration, Instant};

use gnoblin_backend::headless::{Headless, HeadlessConfig};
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

/// How a client closes its window.
#[derive(Clone, Copy, Debug)]
enum Close {
    /// It destroys the role, the plugin surface and the surface, and stays connected.
    Destroy,
    /// It commits no buffer, then destroys the window: the order a terminal or a toolkit closes a window in.
    UnmapThenDestroy,
    /// Its connection ends with the window mapped, so it destroyed nothing.
    Exit,
    /// It commits no buffer, then its connection ends.
    UnmapThenExit,
}

/// Takes a window off the screen the way a toolkit hides it: a commit with no buffer, answered before anything else.
fn unmap(client: &mut Client, window: &Window) {
    window.surface.attach(None, 0, 0);
    window.surface.commit();
    client.roundtrip();
}

/// Closes `window` as `how` says. A client that exits is gone when this returns.
fn close(mut client: Client, window: Window, how: Close) {
    match how {
        Close::Destroy => client.destroy(window),
        Close::UnmapThenDestroy => {
            unmap(&mut client, &window);
            client.destroy(window);
        }
        Close::Exit => {
            drop(window);
            drop(client);
        }
        Close::UnmapThenExit => {
            unmap(&mut client, &window);
            drop(window);
            drop(client);
        }
    }
}

/// Has the plugin turn the compositor's own motion on or off, the way a plugin that animates its own closes does.
fn builtin_motion(plugin: &Plugin, on: bool) {
    let seat = plugin.wait_seat_node();
    plugin.write(seat, &[("builtin_motion", TreeValue::Bool(on))]);
    plugin.wait_published(seat, "builtin_motion", &TreeValue::Bool(on));
}

/// Runs `body` on a fresh session for a client that closes its window as `how` says: on the software renderer, and with
/// `every_renderer` also on GLES and Vulkan. A renderer with no device is skipped with a line saying so, as the renderer
/// tests do. Each window gets a session of its own because the test plugin reports the first window node it saw.
fn on_close(how: Close, every_renderer: bool, body: impl Fn(&Handle, &Plugin) + Clone + Send + 'static) {
    let mut renderers = vec![("software", Ok(Headless::new()))];
    if every_renderer {
        renderers.push(("GLES", Headless::with_config(HeadlessConfig::gles())));
        renderers.push(("Vulkan", Headless::with_config(HeadlessConfig::vulkan())));
    }
    for (name, backend) in renderers {
        let backend = match backend {
            Ok(backend) => backend,
            Err(error) => {
                println!("skipping the {name} renderer: {error}");
                continue;
            }
        };
        let (plugin, hooks) = Plugin::new();
        let body = body.clone();
        Session::start_on(backend, hooks).run(move |session| {
            println!("{how:?} on the {name} renderer");
            body(session, &plugin);
        });
    }
}

/// A module of one test for each way a client closes a window, each running `$run`, so a way that fails does not hide the
/// others.
macro_rules! every_close {
    ($family:ident, $run:path) => {
        mod $family {
            use super::*;

            #[test]
            fn the_client_destroys_it() {
                $run(Close::Destroy)
            }

            #[test]
            fn the_client_unmaps_it_and_destroys_it() {
                $run(Close::UnmapThenDestroy)
            }

            #[test]
            fn the_client_exits_with_it_mapped() {
                $run(Close::Exit)
            }

            #[test]
            fn the_client_unmaps_it_and_exits() {
                $run(Close::UnmapThenExit)
            }
        }
    };
}

/// The window of a client that closed `how` keeps drawing its last picture for as long as the plugin keeps the node, with
/// `closed` true, wherever the plugin puts it, and goes when released.
fn assert_lingers_until_released(session: &Handle, plugin: &Plugin, how: Close) {
    let (node, client, window) = red_window(session, plugin, 10_000);
    close(client, window, how);
    plugin.wait_published(node, "closed", &TreeValue::Bool(true));

    // Longer than any fade of the compositor's own: the node and its picture are still there.
    thread::sleep(Duration::from_millis(600));
    assert_eq!(
        session.probe(INSIDE.0, INSIDE.1),
        RED,
        "{how:?}: the node draws the window's last picture"
    );
    plugin.write(node, &[("x", TreeValue::Double(400.0))]);
    session.wait_for_pixel(INSIDE.0 + 300, INSIDE.1, RED);

    plugin.call(node, "release");
    plugin.wait_destroyed(node);
    let deadline = Instant::now() + TIMEOUT;
    while session.probe(INSIDE.0 + 300, INSIDE.1) == RED {
        assert!(
            Instant::now() < deadline,
            "{how:?}: the released window's picture stays on the output"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

// A terminal or a toolkit unmaps its window and then destroys it; a client that crashes or is killed destroys nothing.
// Every way a client goes keeps the window's last picture for the plugin, on every renderer, with the compositor's own
// motion off, as a plugin that plays its own close has it.
fn keeps_its_picture(how: Close) {
    on_close(how, true, move |session, plugin| {
        builtin_motion(plugin, false);
        assert_lingers_until_released(session, plugin, how);
    });
}
every_close!(a_window_keeps_its_picture_for_the_plugin, keeps_its_picture);

// The compositor's own fade is not what a lingering window shows when the compositor's motion is on: the plugin asked to
// keep the window, so the window stays as it was and the plugin plays the close.
fn stays_as_it_was(how: Close) {
    on_close(how, false, move |session, plugin| {
        assert_lingers_until_released(session, plugin, how);
    });
}
every_close!(
    a_window_stays_as_it_was_while_the_compositors_own_motion_is_on,
    stays_as_it_was
);

// A window its client closed without destroying it, by an unmap or an exit, goes when its time is up like a destroyed one.
fn goes_when_its_time_is_up(how: Close) {
    on_close(how, false, move |session, plugin| {
        builtin_motion(plugin, false);
        let (node, client, window) = red_window(session, plugin, 600);
        let closed_at = Instant::now();
        close(client, window, how);
        plugin.wait_published(node, "closed", &TreeValue::Bool(true));
        plugin.wait_destroyed(node);
        // The composer's clock may count the idle stretch before the close's turn (at most 100 ms), never more.
        assert!(
            closed_at.elapsed() >= Duration::from_millis(450),
            "{how:?}: the window went after {:?}, before its 600 ms were up",
            closed_at.elapsed()
        );
    });
}
every_close!(
    a_window_the_plugin_never_releases_goes_when_its_time_is_up,
    goes_when_its_time_is_up
);

// A client that unmaps a window and maps it again while the plugin still keeps the node has a window again, not a closed
// one: the plugin's node goes, and the window is a new node that is not closed.
#[test]
fn a_window_that_maps_again_while_its_node_lingers_is_a_new_node() {
    let (plugin, hooks) = Plugin::new();
    Session::start_with_plugin(hooks).run(move |session| {
        builtin_motion(&plugin, false);
        let (node, mut client, window) = red_window(session, &plugin, 10_000);
        unmap(&mut client, &window);
        plugin.wait_published(node, "closed", &TreeValue::Bool(true));

        // The client commits the surface again, which asks for a new configure, and draws.
        window.surface.commit();
        client.roundtrip();
        let buffer = client.solid_buffer(200, 150, RED_BGRA);
        window.surface.attach(Some(&buffer), 0, 0);
        window.surface.damage(0, 0, 200, 150);
        window.surface.commit();
        client.roundtrip();

        plugin.wait_destroyed(node);
        // The test plugin lists every node the compositor announced: the window's first one, then its new one.
        let nodes = plugin.wait_window_nodes(2);
        assert_eq!(nodes[0], node);
        assert_ne!(
            plugin.published(nodes[1], "closed"),
            Some(TreeValue::Bool(true)),
            "the window's new node is not closed"
        );
    });
}
