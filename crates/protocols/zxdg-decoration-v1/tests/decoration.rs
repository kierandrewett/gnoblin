//! `xdg-decoration`: who draws a window's frame. While the plugin host has declared that it draws decorations (the
//! main seat's `decorations_available`) a client is told what it asked for; while it has not, every client is told
//! server-side and nobody draws a frame. The ask and the answer are published on the window's node (`decoration_wanted`,
//! `decoration`). Every test runs a real client over a real socket and reads what the client was told and what the
//! plugin was told.

use gnoblin_wayland_testkit::session;

use gnoblin_render::transaction::TreeValue;
use session::plugin::Plugin;
use session::{Client, Session};
use wayland_protocols::xdg::decoration::zv1::client::zxdg_toplevel_decoration_v1::{Error, Mode};

fn text(value: &str) -> TreeValue {
    TreeValue::Text(value.to_owned())
}

#[test]
fn with_no_plugin_a_client_that_asks_for_client_side_is_told_server_side() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let (_window, decoration) = client.create_decorated_window("org.example.foot", "foot", Some(Mode::ClientSide));
        assert_eq!(
            client.wait_decoration_modes(&decoration, 1),
            vec![Mode::ServerSide],
            "no plugin draws frames, so the session has none: the client must not draw its own"
        );
    });
}

#[test]
fn a_plugin_that_holds_the_tree_but_has_not_declared_decorations_leaves_every_window_without_a_frame() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        for (app_id, asked) in [
            ("org.example.gtk", Some(Mode::ServerSide)),
            ("org.example.foot", Some(Mode::ClientSide)),
            ("org.example.qt", None),
        ] {
            let (window, decoration) = client.create_decorated_window(app_id, app_id, asked);
            assert_eq!(
                client.wait_decoration_modes(&decoration, 1),
                vec![Mode::ServerSide],
                "{app_id} asked {asked:?}"
            );
            client.attach_buffer(&window.surface, 200, 150);
            let node = plugin.wait_window_node();
            plugin.wait_published(node, "decoration", &text("none"));
        }
    });
}

#[test]
fn a_client_that_asks_for_server_side_is_told_server_side_while_the_plugin_declares_decorations() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        plugin.declare_decorations(true);
        let mut client = Client::connect(session.socket());
        let (window, decoration) = client.create_decorated_window("org.example.gtk", "GTK", Some(Mode::ServerSide));
        assert_eq!(
            client.wait_decoration_modes(&decoration, 1),
            vec![Mode::ServerSide],
            "the first configure already carries the answer"
        );
        client.attach_buffer(&window.surface, 200, 150);
        let node = plugin.wait_window_node();
        plugin.wait_published(node, "decoration", &text("server"));
        plugin.wait_published(node, "decoration_wanted", &text("server"));
    });
}

#[test]
fn a_client_that_asks_for_client_side_is_told_client_side_even_when_the_plugin_draws() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        plugin.declare_decorations(true);
        let mut client = Client::connect(session.socket());
        let (window, decoration) = client.create_decorated_window("org.example.foot", "foot", Some(Mode::ClientSide));
        assert_eq!(client.wait_decoration_modes(&decoration, 1), vec![Mode::ClientSide]);
        client.attach_buffer(&window.surface, 200, 150);
        let node = plugin.wait_window_node();
        plugin.wait_published(node, "decoration_wanted", &text("client"));
        assert_eq!(
            plugin.published(node, "decoration"),
            None,
            "the window keeps the schema's default, `client`: nothing changed for the plugin to hear"
        );
    });
}

#[test]
fn a_client_that_states_no_preference_is_told_client_side_and_is_unset() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        plugin.declare_decorations(true);
        let mut client = Client::connect(session.socket());
        let (window, decoration) = client.create_decorated_window("org.example.qt", "Qt", None);
        assert_eq!(client.wait_decoration_modes(&decoration, 1), vec![Mode::ClientSide]);
        client.attach_buffer(&window.surface, 200, 150);
        let node = plugin.wait_window_node();
        assert_eq!(plugin.published(node, "decoration"), None);
        assert_eq!(
            plugin.published(node, "decoration_wanted"),
            None,
            "unset is the schema's default"
        );
    });
}

#[test]
fn a_window_whose_client_never_binds_the_manager_draws_its_own_frame() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        plugin.declare_decorations(true);
        let mut client = Client::connect(session.socket());
        let _window = client.map_window("org.example.plain", "Plain");
        let node = plugin.wait_window_node();
        assert_eq!(plugin.published(node, "decoration"), None, "`client`, the default");
        assert_eq!(
            plugin.published(node, "decoration_wanted"),
            None,
            "`unset`, the default"
        );
        assert!(
            client.state.decoration_modes.is_empty(),
            "a client that never bound the manager was told nothing"
        );
    });
}

#[test]
fn a_plugin_that_turns_decorations_off_and_on_sends_every_window_the_new_answer() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        plugin.declare_decorations(true);
        let mut client = Client::connect(session.socket());
        let (window, decoration) = client.create_decorated_window("org.example.gtk", "GTK", Some(Mode::ServerSide));
        client.attach_buffer(&window.surface, 200, 150);
        let node = plugin.wait_window_node();
        assert_eq!(client.wait_decoration_modes(&decoration, 1), vec![Mode::ServerSide]);
        plugin.wait_published(node, "decoration", &text("server"));
        let (foot, foot_decoration) =
            client.create_decorated_window("org.example.foot", "foot", Some(Mode::ClientSide));
        client.attach_buffer(&foot.surface, 200, 150);
        assert_eq!(
            client.wait_decoration_modes(&foot_decoration, 1),
            vec![Mode::ClientSide]
        );

        // A reload that turns decorations off: the plugin clears the declaration while it stays attached.
        plugin.declare_decorations(false);
        plugin.wait_published(node, "decoration", &text("none"));
        assert_eq!(
            client.wait_decoration_modes(&foot_decoration, 2),
            vec![Mode::ClientSide, Mode::ServerSide],
            "the client that drew its own frame is told to stop: the session has no frames"
        );
        assert_eq!(
            client.wait_decoration_modes(&decoration, 1),
            vec![Mode::ServerSide],
            "a window already told server-side keeps that answer and is sent no new configure; now nobody draws the frame"
        );
        assert_eq!(
            plugin.published(node, "decoration_wanted"),
            Some(text("server")),
            "what the client asked for does not change"
        );

        // And on again: the asks they still hold are answered.
        plugin.declare_decorations(true);
        assert_eq!(
            client.wait_decoration_modes(&foot_decoration, 3),
            vec![Mode::ClientSide, Mode::ServerSide, Mode::ClientSide]
        );
        plugin.wait_published(node, "decoration", &text("server"));
        assert_eq!(client.wait_decoration_modes(&decoration, 1), vec![Mode::ServerSide]);
    });
}

#[test]
fn a_plugin_whose_connection_drops_clears_its_declaration_and_its_windows_are_left_without_frames() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        plugin.declare_decorations(true);
        let mut client = Client::connect(session.socket());
        let (window, decoration) = client.create_decorated_window("org.example.gtk", "GTK", Some(Mode::ServerSide));
        client.attach_buffer(&window.surface, 200, 150);
        let node = plugin.wait_window_node();
        assert_eq!(client.wait_decoration_modes(&decoration, 1), vec![Mode::ServerSide]);

        // The plugin crashes: it no longer holds the tree and writes nothing.
        plugin.detach();
        plugin.wait_decorations_declared(false);
        plugin.wait_published(node, "decoration", &text("none"));

        // The next plugin starts from a seat nobody declared on: until it declares, nobody draws frames.
        plugin.attach();
        let (second, second_decoration) =
            client.create_decorated_window("org.example.foot", "Second", Some(Mode::ClientSide));
        client.attach_buffer(&second.surface, 200, 150);
        assert_eq!(
            client.wait_decoration_modes(&second_decoration, 1),
            vec![Mode::ServerSide]
        );
        plugin.declare_decorations(true);
        assert_eq!(
            client.wait_decoration_modes(&second_decoration, 2),
            vec![Mode::ServerSide, Mode::ClientSide],
            "with a plugin drawing, the client's own wish is honoured again"
        );
        assert_eq!(
            client.wait_decoration_modes(&decoration, 1),
            vec![Mode::ServerSide],
            "the first window's answer never changed"
        );
        plugin.wait_published(node, "decoration", &text("server"));
    });
}

#[test]
fn a_client_that_changes_its_mind_is_answered_again() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        plugin.declare_decorations(true);
        let mut client = Client::connect(session.socket());
        let (window, decoration) = client.create_decorated_window("org.example.gtk", "GTK", Some(Mode::ServerSide));
        client.attach_buffer(&window.surface, 200, 150);
        let node = plugin.wait_window_node();
        assert_eq!(client.wait_decoration_modes(&decoration, 1), vec![Mode::ServerSide]);

        decoration.set_mode(Mode::ClientSide);
        assert_eq!(
            client.wait_decoration_modes(&decoration, 2),
            vec![Mode::ServerSide, Mode::ClientSide]
        );
        plugin.wait_published(node, "decoration", &text("client"));
        plugin.wait_published(node, "decoration_wanted", &text("client"));

        decoration.unset_mode();
        client.roundtrip();
        plugin.wait_published(node, "decoration_wanted", &text("unset"));
        assert_eq!(
            plugin.published(node, "decoration"),
            Some(text("client")),
            "a client with no preference keeps its own frame"
        );
    });
}

/// A window that unmaps (commits no buffer) is configured afresh when it commits again, and that configure keeps its
/// answer. foot showed the bug: closing, it unmapped and was told client-side in the new configure, so a client that
/// shows the same toplevel again would have drawn its own frame in a session with none.
#[test]
fn a_window_that_unmaps_and_maps_again_keeps_its_answer() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let (window, decoration) = client.create_decorated_window("org.example.foot", "foot", Some(Mode::ServerSide));
        client.attach_buffer(&window.surface, 200, 150);
        assert_eq!(client.wait_decoration_modes(&decoration, 1), vec![Mode::ServerSide]);

        window.surface.attach(None, 0, 0);
        window.surface.commit();
        client.roundtrip();
        // The first commit after the unmap, which the compositor answers with a new initial configure.
        window.surface.commit();
        client.roundtrip();
        client.roundtrip();
        let modes = client.wait_decoration_modes(&decoration, 1);
        assert!(
            modes.iter().all(|mode| *mode == Mode::ServerSide),
            "every configure, the one after the unmap too, says server-side: {modes:?}"
        );
    });
}

/// The protocol makes the client destroy a decoration before its toplevel. A toplevel that goes first is the client's
/// error, and it is raised on the manager the decoration came from.
#[test]
fn destroying_a_toplevel_before_its_decoration_is_an_error() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let (window, _decoration) = client.create_decorated_window("org.example.orphan", "Orphan", None);
        window.toplevel.destroy();
        let (interface, code) = client.protocol_error();
        assert_eq!(interface, "zxdg_decoration_manager_v1");
        assert_eq!(code, Error::Orphaned as u32);
    });
}

/// The order the protocol asks for is not an error, and a second toplevel can be decorated afterwards.
#[test]
fn destroying_a_decoration_before_its_toplevel_is_not_an_error() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let (window, decoration) = client.create_decorated_window("org.example.ordered", "Ordered", None);
        decoration.destroy();
        window.toplevel.destroy();
        client.roundtrip();
        let (_second, decoration) = client.create_decorated_window("org.example.second", "Second", None);
        assert_eq!(client.wait_decoration_modes(&decoration, 1), vec![Mode::ServerSide]);
    });
}
