//! A client's or a taskbar's request of a toplevel, against a session with and without a plugin.
//!
//! With a plugin holding the tree the window manager does not act on a request: it becomes an event on the window's
//! node and nothing changes until the plugin answers by writing the node (`maximised`, `fullscreen`, `minimised`,
//! `width`, `height`) or calling `close`. The compositor turns those writes into the client's configure. With no
//! plugin the window manager decides, as it always has. Each test asserts on both ends: what the plugin was sent, and
//! what the client was configured to.

use gnoblin_wayland_testkit::session;

use std::thread;
use std::time::{Duration, Instant};

use gnoblin_render::transaction::TreeValue;
use gnoblin_wayland::WindowChange;
use session::plugin::Plugin;
use session::{Client, Session, TIMEOUT};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1;

/// The `xdg_toplevel.state` values a configure carries.
const MAXIMIZED: u32 = 1;
const FULLSCREEN: u32 = 2;

/// The state values `zwlr_foreign_toplevel_handle_v1.state` carries.
const FOREIGN_MINIMISED: u8 = 1;

/// Lets the client hear everything the session has sent for a while, so a change that should not happen has time to
/// show itself.
fn settle(client: &mut Client) {
    for _ in 0..20 {
        client.roundtrip();
        thread::sleep(Duration::from_millis(5));
    }
}

/// Binds the taskbar's manager and waits for it to know `count` windows.
fn taskbar_with(handle: &session::Handle, count: usize) -> Client {
    let mut taskbar = Client::connect(handle.socket());
    let _manager: zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1 = taskbar
        .globals
        .bind(&taskbar.qh, 1..=3, ())
        .expect("a client on the session socket sees zwlr_foreign_toplevel_manager_v1");
    taskbar.wait_until(&format!("{count} toplevels"), |state| {
        state.toplevels.len() == count && state.toplevels.values().all(|toplevel| toplevel.dones >= 1)
    });
    taskbar
}

/// The handle id of the window titled `title`.
fn handle_of(taskbar: &Client, title: &str) -> u32 {
    taskbar
        .state
        .toplevels
        .iter()
        .find(|(_, toplevel)| toplevel.title == title)
        .map(|(id, _)| *id)
        .unwrap_or_else(|| panic!("no toplevel titled {title}: {:#?}", taskbar.state.toplevels))
}

#[test]
fn a_client_maximise_is_a_request_and_the_plugins_answer_is_the_configure() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.gnoblin.Max", "Max");
        let node = plugin.wait_window_node();
        settle(&mut client);
        let (width, height) = (client.state.width, client.state.height);

        window.toplevel.set_maximized();
        client.roundtrip();
        plugin.wait_request(node, "maximize", 1);
        settle(&mut client);
        assert!(
            !client.state.states.contains(&MAXIMIZED),
            "nothing maximises the window until the plugin answers: {:?}",
            client.state.states
        );
        assert_eq!((client.state.width, client.state.height), (width, height));

        plugin.write(
            node,
            &[
                ("maximised", TreeValue::Bool(true)),
                ("width", TreeValue::Double(640.0)),
                ("height", TreeValue::Double(480.0)),
            ],
        );
        client.wait_until("the maximised configure", |state| {
            state.states.contains(&MAXIMIZED) && state.width == 640 && state.height == 480
        });

        window.toplevel.unset_maximized();
        client.roundtrip();
        plugin.wait_request(node, "unmaximize", 1);
        plugin.write(
            node,
            &[
                ("maximised", TreeValue::Bool(false)),
                ("width", TreeValue::Double(200.0)),
                ("height", TreeValue::Double(150.0)),
            ],
        );
        client.wait_until("the restored configure", |state| {
            !state.states.contains(&MAXIMIZED) && state.width == 200 && state.height == 150
        });
    });
}

#[test]
fn a_client_fullscreen_is_a_request_and_the_plugins_answer_is_the_configure() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.gnoblin.Full", "Full");
        let node = plugin.wait_window_node();

        window.toplevel.set_fullscreen(None);
        client.roundtrip();
        plugin.wait_request(node, "fullscreen", 1);
        settle(&mut client);
        assert!(
            !client.state.states.contains(&FULLSCREEN),
            "nothing fullscreens the window until the plugin answers: {:?}",
            client.state.states
        );

        plugin.write(
            node,
            &[
                ("fullscreen", TreeValue::Bool(true)),
                ("width", TreeValue::Double(1024.0)),
                ("height", TreeValue::Double(768.0)),
            ],
        );
        client.wait_until("the fullscreen configure", |state| {
            state.states.contains(&FULLSCREEN) && state.width == 1024 && state.height == 768
        });

        window.toplevel.unset_fullscreen();
        client.roundtrip();
        plugin.wait_request(node, "unfullscreen", 1);
        plugin.write(node, &[("fullscreen", TreeValue::Bool(false))]);
        client.wait_until("the configure that leaves fullscreen", |state| {
            !state.states.contains(&FULLSCREEN)
        });
    });
}

#[test]
fn a_plugin_that_refuses_leaves_the_window_as_it_was() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.gnoblin.Refused", "Refused");
        let node = plugin.wait_window_node();
        settle(&mut client);
        let before = (client.state.width, client.state.height, client.state.states.clone());

        window.toplevel.set_maximized();
        window.toplevel.set_fullscreen(None);
        window.toplevel.set_minimized();
        client.roundtrip();
        plugin.wait_request(node, "maximize", 1);
        plugin.wait_request(node, "fullscreen", 1);
        plugin.wait_request(node, "minimize", 1);
        settle(&mut client);

        assert_eq!(
            (client.state.width, client.state.height, client.state.states.clone()),
            before,
            "the plugin answered nothing, so no configure changed the window"
        );
    });
}

#[test]
fn a_client_minimise_is_a_request_and_the_plugin_hides_the_window() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.gnoblin.Hide", "Hide");
        let node = plugin.wait_window_node();
        let mut taskbar = taskbar_with(session, 1);

        window.toplevel.set_minimized();
        client.roundtrip();
        plugin.wait_request(node, "minimize", 1);
        settle(&mut taskbar);
        assert!(
            !taskbar
                .state
                .toplevels
                .values()
                .any(|toplevel| toplevel.states.contains(&FOREIGN_MINIMISED)),
            "the window is not minimised until the plugin says so"
        );

        plugin.write(node, &[("minimised", TreeValue::Bool(true))]);
        taskbar.wait_until("the minimised state", |state| {
            state
                .toplevels
                .values()
                .any(|toplevel| toplevel.states.contains(&FOREIGN_MINIMISED) && toplevel.outputs.is_empty())
        });

        plugin.write(node, &[("minimised", TreeValue::Bool(false))]);
        taskbar.wait_until("the restored state", |state| {
            state
                .toplevels
                .values()
                .any(|toplevel| !toplevel.states.contains(&FOREIGN_MINIMISED) && !toplevel.outputs.is_empty())
        });
    });
}

#[test]
fn every_taskbar_request_is_a_request_to_the_plugin_and_close_waits_for_the_plugin() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let _window = client.map_window("org.gnoblin.Bar", "Bar");
        let node = plugin.wait_window_node();
        let mut taskbar = taskbar_with(session, 1);
        let id = handle_of(&taskbar, "Bar");

        {
            let handle = &taskbar.state.handles[&id];
            handle.activate(&taskbar.seat);
            handle.set_maximized();
            handle.unset_maximized();
            handle.set_minimized();
            handle.unset_minimized();
            handle.set_fullscreen(None);
            handle.unset_fullscreen();
            handle.close();
        }
        taskbar.roundtrip();

        plugin.wait_request(node, "close", 1);
        assert_eq!(
            plugin.requests(node),
            [
                "activate",
                "maximize",
                "unmaximize",
                "minimize",
                "unminimize",
                "fullscreen",
                "unfullscreen",
                "close"
            ],
            "each taskbar request reached the plugin, in the order it was made"
        );
        settle(&mut client);
        assert!(
            !client.state.closed,
            "the client is not asked to close until the plugin calls `close`"
        );

        plugin.call(node, "close");
        let deadline = Instant::now() + TIMEOUT;
        while !client.state.closed {
            client.roundtrip();
            assert!(
                Instant::now() < deadline,
                "the plugin's `close` never reached the client"
            );
            thread::sleep(Duration::from_millis(5));
        }
    });
}

#[test]
fn with_no_plugin_a_client_fullscreen_and_minimise_are_applied_by_the_window_manager() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.gnoblin.Direct", "Direct");
        session.wait_for(|observation| observation.only().is_some_and(|window| window.mapped));

        window.toplevel.set_fullscreen(None);
        client.wait_until("the fullscreen configure", |state| state.states.contains(&FULLSCREEN));
        assert_eq!(
            (client.state.width, client.state.height),
            session.screen(),
            "a fullscreen window covers the output"
        );
        window.toplevel.unset_fullscreen();
        client.wait_until("the configure that leaves fullscreen", |state| {
            !state.states.contains(&FULLSCREEN)
        });

        window.toplevel.set_minimized();
        client.roundtrip();
        session.wait_for(|observation| observation.only().is_some_and(|window| !window.visible));
    });
}

#[test]
fn a_plugin_that_lets_go_of_the_tree_gives_requests_back_to_the_window_manager() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.gnoblin.Returned", "Returned");
        let node = plugin.wait_window_node();

        window.toplevel.set_fullscreen(None);
        client.roundtrip();
        plugin.wait_request(node, "fullscreen", 1);
        settle(&mut client);
        assert!(
            !client.state.states.contains(&FULLSCREEN),
            "the plugin holds the request"
        );
        window.toplevel.unset_fullscreen();
        client.roundtrip();
        plugin.wait_request(node, "unfullscreen", 1);

        plugin.detach();
        // Give the frame that reads the detach time to run before the request that follows it.
        thread::sleep(Duration::from_millis(100));
        window.toplevel.set_fullscreen(None);
        client.wait_until("the window manager's fullscreen configure", |state| {
            state.states.contains(&FULLSCREEN)
        });
    });
}

/// The size a toolkit's window draws at before anyone asks it for another.
const OWN_SIZE: (i32, i32) = (800, 600);

/// The window a toolkit client makes: its size limits first, then a buffer at its own size with the window geometry
/// set to it, which is what Ghostty sent in `gnoblin-2jv2`'s trace.
fn toolkit_window(client: &mut Client, title: &str) -> session::Window {
    let window = client.create_window("org.gnoblin.Toolkit", title);
    window.toplevel.set_min_size(139, 126);
    window.toplevel.set_max_size(0, 0);
    client.draw_configured(&window, OWN_SIZE);
    window
}

/// Runs the session for a while with a client that answers every configure after `since` (an index into its log) by
/// drawing at its size, as a toolkit does, so a configure the compositor sends late has the time to arrive and is
/// answered like the first.
fn settle_drawing(client: &mut Client, window: &session::Window, since: usize) {
    let mut answered = since;
    for _ in 0..40 {
        client.roundtrip();
        // What the client knows when it decides to draw: a configure the commit itself provokes is a new one.
        let known = client.state.configure_log.len();
        if known > answered {
            answered = known;
            client.draw_configured(window, OWN_SIZE);
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// Fails unless the client was configured to `size`, maximised or not as `maximised` says, by the configures it got
/// after `since` (an index into its log), and was never configured to anything else after that: a later configure with
/// another size or state is the window snapping back.
#[track_caller]
fn assert_configured_for_good(client: &Client, since: usize, maximised: bool, size: (i32, i32)) {
    let log = &client.state.configure_log[since..];
    let arrived = log
        .iter()
        .position(|configure| {
            (configure.width, configure.height) == size && configure.states.contains(&MAXIMIZED) == maximised
        })
        .unwrap_or_else(|| panic!("the client was never configured to {size:?} (maximised {maximised}): {log:#?}"));
    for later in &log[arrived..] {
        assert_eq!(
            ((later.width, later.height), later.states.contains(&MAXIMIZED)),
            (size, maximised),
            "the window was configured again after it reached {size:?} (maximised {maximised}): {:#?}",
            &log[arrived..]
        );
    }
}

/// The window manager maximises on a control request, as `gnoblinctl window maximize` makes, and un-maximises on the
/// next. Neither configure is followed by one that takes the window back to the size it had: `gnoblin-2jv2` saw a
/// maximised toolkit window configured to its old size 40 ms after the client had drawn the maximised one.
#[test]
fn a_window_maximised_by_a_control_request_is_not_configured_back_to_its_old_size() {
    let session = Session::start_allowing_focus();
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = toolkit_window(&mut client, "Max");
        let id = session
            .wait_for(|observation| observation.titled("Max").is_some_and(|window| window.mapped))
            .titled("Max")
            .expect("the window")
            .id;

        let asked = client.state.configure_log.len();
        assert!(matches!(
            session.control.window_control(id, WindowChange::Maximised(true)),
            Some(Ok(()))
        ));
        client.wait_until("the maximised configure", |state| state.states.contains(&MAXIMIZED));
        settle_drawing(&mut client, &window, asked);
        assert_configured_for_good(&client, asked, true, session.screen());

        let asked = client.state.configure_log.len();
        assert!(matches!(
            session.control.window_control(id, WindowChange::Maximised(false)),
            Some(Ok(()))
        ));
        client.wait_until("the configure that leaves maximise", |state| {
            !state.states.contains(&MAXIMIZED)
        });
        settle_drawing(&mut client, &window, asked);
        assert_configured_for_good(&client, asked, false, OWN_SIZE);
    });
}

/// A toolkit that asks to be maximised itself (`xdg_toplevel.set_maximized`, as a titlebar double click does) is
/// maximised once and stays at the work area, and asking to leave maximise restores the size it had.
#[test]
fn a_window_that_asks_to_be_maximised_is_not_configured_back_to_its_old_size() {
    let session = Session::start_allowing_focus();
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let window = toolkit_window(&mut client, "Ask");
        session.wait_for(|observation| observation.titled("Ask").is_some_and(|window| window.mapped));

        let asked = client.state.configure_log.len();
        window.toplevel.set_maximized();
        client.wait_until("the maximised configure", |state| state.states.contains(&MAXIMIZED));
        settle_drawing(&mut client, &window, asked);
        assert_configured_for_good(&client, asked, true, session.screen());

        let asked = client.state.configure_log.len();
        window.toplevel.unset_maximized();
        client.wait_until("the configure that leaves maximise", |state| {
            !state.states.contains(&MAXIMIZED)
        });
        settle_drawing(&mut client, &window, asked);
        assert_configured_for_good(&client, asked, false, OWN_SIZE);
    });
}

/// With a plugin holding the tree the same control request is the plugin's to answer. It answers as the stock plugin does,
/// with the flag and the work area's size in one write, and the window is configured once, to that size.
#[test]
fn a_window_the_plugin_maximises_is_not_configured_back_to_its_old_size() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let window = toolkit_window(&mut client, "Plugined");
        let node = plugin.wait_window_node();
        let id = session
            .wait_for(|observation| observation.titled("Plugined").is_some_and(|window| window.mapped))
            .titled("Plugined")
            .expect("the window")
            .id;
        let (width, height) = session.screen();

        let asked = client.state.configure_log.len();
        assert!(matches!(
            session.control.window_control(id, WindowChange::Maximised(true)),
            Some(Ok(()))
        ));
        plugin.wait_request(node, "maximize", 1);
        plugin.write(
            node,
            &[
                ("maximised", TreeValue::Bool(true)),
                ("width", TreeValue::Double(f64::from(width))),
                ("height", TreeValue::Double(f64::from(height))),
            ],
        );
        client.wait_until("the maximised configure", |state| state.states.contains(&MAXIMIZED));
        settle_drawing(&mut client, &window, asked);
        assert_configured_for_good(&client, asked, true, (width, height));

        let asked = client.state.configure_log.len();
        assert!(matches!(
            session.control.window_control(id, WindowChange::Maximised(false)),
            Some(Ok(()))
        ));
        plugin.wait_request(node, "unmaximize", 1);
        plugin.write(
            node,
            &[
                ("maximised", TreeValue::Bool(false)),
                ("width", TreeValue::Double(f64::from(OWN_SIZE.0))),
                ("height", TreeValue::Double(f64::from(OWN_SIZE.1))),
            ],
        );
        client.wait_until("the configure that leaves maximise", |state| {
            !state.states.contains(&MAXIMIZED)
        });
        settle_drawing(&mut client, &window, asked);
        assert_configured_for_good(&client, asked, false, OWN_SIZE);
    });
}

/// Commits a buffer of `size` with the window geometry set to it, whatever the client was last asked.
fn draw_at(client: &mut Client, window: &session::Window, size: (i32, i32)) {
    let buffer = client.buffer(size.0, size.1);
    window.xdg_surface.set_window_geometry(0, 0, size.0, size.1);
    window.surface.attach(Some(&buffer), 0, 0);
    window.surface.damage(0, 0, size.0, size.1);
    window.surface.commit();
    client.roundtrip();
}

/// A floating client may draw a size of its own for the size it acknowledged, as a browser draws the size it remembers. Maximised to
/// that very size, it commits once more at its own size before it acknowledges the maximised configure: that commit answers the
/// floating configure, so the window keeps the size the plugin wrote and the client's old geometry is never published over it.
#[test]
fn a_commit_before_the_maximised_configure_is_acknowledged_keeps_the_size_the_plugin_wrote() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.example.Remembers", "Remembers");
        let node = plugin.wait_window_node();
        let size = |width: i32, height: i32| {
            [
                ("width", TreeValue::Double(f64::from(width))),
                ("height", TreeValue::Double(f64::from(height))),
            ]
        };
        let (asked, own) = ((400, 200), (380, 260));

        // Floating: asked 400 by 200, the client draws 380 by 260, and the window takes the size the client drew.
        plugin.write(node, &size(asked.0, asked.1));
        client.wait_until("the floating configure", |state| (state.width, state.height) == asked);
        draw_at(&mut client, &window, own);
        plugin.wait_published(node, "height", &TreeValue::Double(f64::from(own.1)));
        // A redraw: the window holds what the client draws, so the compositor reports no other drawn size.
        draw_at(&mut client, &window, own);
        plugin.wait_published(node, "committed_size", &TreeValue::ListDouble(Vec::new()));

        // Maximised to the size it acknowledged. The client hears the configure but commits at its own size before it acknowledges it.
        let from = |key: &str| plugin.published_all(node, key).len();
        let (from_width, from_height, from_drawn) = (from("width"), from("height"), from("committed_size"));
        client.state.hold_acks = true;
        let [width, height] = size(asked.0, asked.1);
        plugin.write(node, &[("maximised", TreeValue::Bool(true)), width, height]);
        client.wait_until("the maximised configure", |state| state.states.contains(&MAXIMIZED));
        draw_at(&mut client, &window, own);
        // The compositor tells the plugin what the client drew: in the same batch as any size it gave the window for that commit.
        let drew = |drawn: (i32, i32)| TreeValue::ListDouble(vec![f64::from(drawn.0), f64::from(drawn.1)]);
        wait_committed(&plugin, node, from_drawn, &drew(own));

        // Then it acknowledges the maximised configure and draws it.
        client.state.hold_acks = false;
        let serial = client.state.last_serial;
        window.xdg_surface.ack_configure(serial);
        draw_at(&mut client, &window, asked);
        plugin.wait_published(node, "committed_size", &TreeValue::ListDouble(Vec::new()));
        for (key, from, wrote) in [("width", from_width, asked.0), ("height", from_height, asked.1)] {
            let published = &plugin.published_all(node, key)[from..];
            assert!(
                published.iter().all(|value| *value == TreeValue::Double(f64::from(wrote))),
                "the commit made before the maximised configure was acknowledged gave the window no {key} but the plugin's {wrote}: \
                 {published:?}"
            );
        }
    });
}

/// A client may acknowledge the maximised configure and commit only its content subsurface, as a browser does, while its window's
/// own surface still shows the old picture. That commit says nothing of the window's size: the window keeps the size the plugin
/// wrote, and the client's old size is never published over it (nor sent back to it as its maximised size).
#[test]
fn a_maximised_configure_acknowledged_by_a_subsurface_commit_keeps_the_size_the_plugin_wrote() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.example.Later", "Later");
        let node = plugin.wait_window_node();
        // The content, in a subsurface that commits on its own.
        let subcompositor: wayland_client::protocol::wl_subcompositor::WlSubcompositor =
            client.globals.bind(&client.qh, 1..=1, ()).expect("wl_subcompositor");
        let content = client.compositor.create_surface(&client.qh, ());
        let subsurface = subcompositor.get_subsurface(&content, &window.surface, &client.qh, ());
        subsurface.set_desync();
        let picture = client.buffer(40, 40);
        content.attach(Some(&picture), 0, 0);
        content.commit();
        let size = |width: i32, height: i32| {
            [
                ("width", TreeValue::Double(f64::from(width))),
                ("height", TreeValue::Double(f64::from(height))),
            ]
        };
        let (floating, filled) = ((400, 200), (500, 300));

        plugin.write(node, &size(floating.0, floating.1));
        client.wait_until("the floating configure", |state| {
            (state.width, state.height) == floating
        });
        draw_at(&mut client, &window, floating);
        plugin.wait_published(node, "committed_size", &TreeValue::ListDouble(Vec::new()));

        // Maximised. The client acknowledges the configure and commits its old picture, then draws the maximised size.
        let from = |key: &str| plugin.published_all(node, key).len();
        let (from_width, from_height, from_drawn) = (from("width"), from("height"), from("committed_size"));
        client.state.hold_acks = true;
        let [width, height] = size(filled.0, filled.1);
        plugin.write(node, &[("maximised", TreeValue::Bool(true)), width, height]);
        client.wait_until("the maximised configure", |state| state.states.contains(&MAXIMIZED));
        client.state.hold_acks = false;
        let serial = client.state.last_serial;
        window.xdg_surface.ack_configure(serial);
        content.damage(0, 0, 40, 40);
        content.commit();
        client.roundtrip();
        let drew = |drawn: (i32, i32)| TreeValue::ListDouble(vec![f64::from(drawn.0), f64::from(drawn.1)]);
        wait_committed(&plugin, node, from_drawn, &drew(floating));

        draw_at(&mut client, &window, filled);
        plugin.wait_published(node, "committed_size", &TreeValue::ListDouble(Vec::new()));
        for (key, from, wrote) in [("width", from_width, filled.0), ("height", from_height, filled.1)] {
            let published = &plugin.published_all(node, key)[from..];
            assert!(
                published
                    .iter()
                    .all(|value| *value == TreeValue::Double(f64::from(wrote))),
                "the subsurface's commit gave the window no {key} but the plugin's {wrote}: {published:?}"
            );
        }
    });
}

/// A maximised client that draws whole cells draws a little less than the work area: its window is the size it drew, so the frame
/// and everything drawn round the window meet the picture with no gap.
#[test]
fn a_maximised_client_that_draws_less_than_it_was_asked_is_the_size_it_drew() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.example.Cells", "Cells");
        let node = plugin.wait_window_node();
        let (asked, drawn) = ((500, 300), (493, 288));
        plugin.write(
            node,
            &[
                ("maximised", TreeValue::Bool(true)),
                ("width", TreeValue::Double(f64::from(asked.0))),
                ("height", TreeValue::Double(f64::from(asked.1))),
            ],
        );
        client.wait_until("the maximised configure", |state| {
            state.states.contains(&MAXIMIZED) && (state.width, state.height) == asked
        });
        draw_at(&mut client, &window, drawn);
        plugin.wait_published(node, "width", &TreeValue::Double(f64::from(drawn.0)));
        plugin.wait_published(node, "height", &TreeValue::Double(f64::from(drawn.1)));
    });
}

/// Waits until the compositor has published `drawn` as the size `node`'s client drew (`committed_size`), after the first `from`
/// such publishes.
#[track_caller]
fn wait_committed(plugin: &Plugin, node: gnoblin_types::NodeId, from: usize, drawn: &TreeValue) {
    let deadline = Instant::now() + TIMEOUT;
    while !plugin.published_all(node, "committed_size")[from..].contains(drawn) {
        assert!(
            Instant::now() < deadline,
            "the compositor never published that the client drew {drawn:?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// The frame's corner of the only window the session manages: what a surface-local point is shifted by.
fn frame_corner(session: &session::Handle) -> (i32, i32) {
    let geometry = session
        .wait_for(|observation| observation.only().is_some_and(|window| window.mapped))
        .only()
        .expect("one window")
        .geometry;
    (geometry.x, geometry.y)
}

#[test]
fn a_window_menu_request_with_an_issued_serial_reaches_the_plugin_at_its_anchor_and_is_not_published_twice() {
    // The failure mode: the menu is asked for, the plugin host holds the tree, and either nobody hears it (no menu ever
    // opens) or both the plugin and an extension subscribed to `menu_requested` open one, stacked.
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.gnoblin.Menu", "Menu");
        let node = plugin.wait_window_node();
        let serial = session.click_for_serial(&mut client);
        let (x, y) = frame_corner(session);

        window.toplevel.show_window_menu(&client.seat, serial, 30, 40);
        client.roundtrip();
        plugin.wait_request(node, "menu", 1);

        assert_eq!(
            plugin.menu_anchors(node),
            [(x + 30, y + 40)],
            "the anchor is the surface point in global coordinates"
        );
        assert!(
            session.windows().menu_requests().is_empty(),
            "the plugin host draws the menu, so no `menu_requested` goes to a second subscriber: {:?}",
            session.windows().menu_requests()
        );
    });
}

#[test]
fn a_window_menu_request_with_a_serial_nobody_issued_reaches_nobody() {
    // The failure mode: a client opens menus on its own, and a menu takes the keyboard, so it steals it. The serial
    // check holds whether or not a plugin is attached.
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.gnoblin.Menu", "Menu");
        let node = plugin.wait_window_node();
        let issued = session.click_for_serial(&mut client);

        // One more than the last serial the client was handed was never handed to it.
        window
            .toplevel
            .show_window_menu(&client.seat, issued.wrapping_add(1_000_003), 30, 40);
        window.toplevel.show_window_menu(&client.seat, 0, 30, 40);
        client.roundtrip();
        settle(&mut client);

        assert!(
            plugin.menu_anchors(node).is_empty(),
            "an unissued serial opens no menu: {:?}",
            plugin.menu_anchors(node)
        );
        assert!(session.windows().menu_requests().is_empty());
    });
}

#[test]
fn a_window_menu_request_with_no_plugin_is_published_for_a_subscriber_as_before() {
    let session = Session::start();
    session.run(move |session| {
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.gnoblin.Menu", "Menu");
        let serial = session.click_for_serial(&mut client);
        let (x, y) = frame_corner(session);

        window.toplevel.show_window_menu(&client.seat, serial, 30, 40);
        client.roundtrip();
        let observation = session.wait_for(|observation| !observation.menu_requests().is_empty());
        let request = &observation.menu_requests()[0];
        assert_eq!((request.anchor().x(), request.anchor().y()), (x + 30, y + 40));
    });
}
