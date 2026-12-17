//! A window node's `resize_edges`: the edges the plugin is moving in a resize. While it holds `left` (`top`), a client that
//! draws another width (height) than it was asked keeps its right (bottom) edge where the plugin's latest write put it.
//! Every test runs a real client over a real socket that answers each configure with a size of its own, as a terminal does
//! with whole character cells, and reads what the plugin is told back.
//!
//! # Failure modes
//!
//! 1. A name that is not an edge, or both edges of one axis, is taken.
//! 2. The far edge moves when the client draws a size of its own during a resize from the near side.
//! 3. A move written during the resize is pulled back to the old far edge.
//! 4. The resize's last step, answered after the plugin cleared the edges, moves the far edge.
//! 5. A write that moves the near side keeps the far edge with no edge named (the old guess from the write's shape).
//! 6. A hold outlives what ran it: the window unmapped, or the plugin host let go of the tree.
//! 7. A commit that answers a configure older than the newest, the plugin having written the next size meanwhile, is drawn
//!    at the place for the size the client drew before, so the far edge moves until the client answers the newest.

use gnoblin_wayland_testkit::session;

use gnoblin_render::transaction::{Code, TreeValue};
use gnoblin_types::NodeId;
use session::plugin::Plugin;
use session::{Client, Session, Window};

fn edges(names: &[&str]) -> TreeValue {
    TreeValue::ListText(names.iter().map(|name| (*name).to_owned()).collect())
}

fn number(value: f64) -> TreeValue {
    TreeValue::Double(value)
}

/// Writes the window's rectangle, with `resize_edges` too when `held` names it, in one transaction.
fn write_rect(plugin: &Plugin, node: NodeId, rect: (f64, f64, f64, f64), held: Option<&[&str]>) {
    let mut values = vec![
        ("x", number(rect.0)),
        ("y", number(rect.1)),
        ("width", number(rect.2)),
        ("height", number(rect.3)),
    ];
    if let Some(held) = held {
        values.push(("resize_edges", edges(held)));
    }
    plugin.write(node, &values);
}

/// Waits for the configure that names `asked`, then draws `less` narrower and shorter than that, as a terminal rounds a
/// size down to whole character cells.
fn draw_less(client: &mut Client, window: &Window, asked: (i32, i32), less: (i32, i32)) {
    client.wait_until("the configure that names the size", |app| {
        (app.width, app.height) == asked
    });
    let (width, height) = (asked.0 - less.0, asked.1 - less.1);
    let buffer = client.buffer(width, height);
    window.xdg_surface.set_window_geometry(0, 0, width, height);
    window.surface.attach(Some(&buffer), 0, 0);
    window.surface.damage(0, 0, width, height);
    window.surface.commit();
    client.roundtrip();
}

/// A window placed at 300, 100 by 400 by 200, whose client has answered a configure that named a size.
fn placed(plugin: &Plugin, client: &mut Client) -> (Window, NodeId) {
    let window = client.map_window("org.example.cells", "Cells");
    let node = plugin.wait_window_node();
    write_rect(plugin, node, (300.0, 100.0, 400.0, 200.0), None);
    draw_less(client, &window, (400, 200), (0, 0));
    plugin.wait_published(node, "width", &number(400.0));
    (window, node)
}

#[test]
fn resize_edges_refuses_a_name_that_is_not_an_edge_and_both_edges_of_one_axis() {
    let (plugin, hooks) = Plugin::new();
    Session::start_with_plugin(hooks).run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let _window = client.map_window("org.example.cells", "Cells");
        let node = plugin.wait_window_node();
        for refused in [
            &["middle"][..],
            &["left", "right"],
            &["top", "bottom"],
            &["left", "top", "bottom"],
        ] {
            assert_eq!(
                plugin.try_write(node, &[("resize_edges", edges(refused))]),
                Err(Code::BadValue),
                "{refused:?} is refused"
            );
        }
        for taken in [&["left"][..], &["top", "left"], &["right", "bottom"], &[]] {
            assert_eq!(
                plugin.try_write(node, &[("resize_edges", edges(taken))]),
                Ok(()),
                "{taken:?} is taken"
            );
        }
    });
}

#[test]
fn a_client_that_draws_its_own_size_keeps_the_far_edge_the_plugin_holds_to_the_last_step() {
    let (plugin, hooks) = Plugin::new();
    Session::start_with_plugin(hooks).run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let (window, node) = placed(&plugin, &mut client);

        // A resize from the left: the right edge is at 700. The client draws 7 pixels narrower than it is asked.
        write_rect(&plugin, node, (280.0, 100.0, 420.0, 200.0), Some(&["left"]));
        draw_less(&mut client, &window, (420, 200), (7, 0));
        plugin.wait_published(node, "x", &number(700.0 - 413.0));
        plugin.wait_published(node, "width", &number(413.0));

        // A move during the resize: the right edge goes where the write puts it, 800.
        write_rect(&plugin, node, (380.0, 100.0, 420.0, 200.0), None);
        draw_less(&mut client, &window, (420, 200), (5, 0));
        plugin.wait_published(node, "x", &number(800.0 - 415.0));

        // The last step, with the end of the resize after it in the same transaction, as a drag's release writes them: the
        // step keeps the edge too.
        write_rect(&plugin, node, (360.0, 100.0, 440.0, 200.0), Some(&[]));
        draw_less(&mut client, &window, (440, 200), (7, 0));
        plugin.wait_published(node, "x", &number(800.0 - 433.0));

        // With no edge named, a write that moves the left side is drawn where the plugin put it, whatever the client draws.
        write_rect(&plugin, node, (350.0, 100.0, 450.0, 200.0), None);
        draw_less(&mut client, &window, (450, 200), (3, 0));
        plugin.wait_published(node, "width", &number(447.0));
        assert_eq!(
            plugin.published(node, "x"),
            Some(number(350.0)),
            "nothing holds the right edge"
        );
    });
}

#[test]
fn a_commit_that_answers_an_older_configure_is_drawn_where_the_far_edge_is_held() {
    const RED: [u8; 4] = [255, 0, 0, 255];
    let (plugin, hooks) = Plugin::new();
    Session::start_with_plugin(hooks).run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let (window, node) = placed(&plugin, &mut client);

        // A resize from the left, the right edge at 700: the plugin writes the next size before the client has drawn the first.
        client.state.hold_acks = true;
        write_rect(&plugin, node, (280.0, 100.0, 420.0, 200.0), Some(&["left"]));
        client.wait_until("the resize's first configure", |app| app.width == 420);
        let first = client.state.last_serial;
        write_rect(&plugin, node, (270.0, 100.0, 430.0, 200.0), None);
        client.wait_until("the resize's second configure", |app| app.width == 430);

        // The client answers the first, 7 pixels narrower, as a terminal rounds down to whole cells. The node keeps the size the
        // plugin wrote last, and the window is drawn with its right edge at 700 all the same.
        window.xdg_surface.ack_configure(first);
        let red = client.solid_buffer(413, 200, [0, 0, 255, 255]);
        window.xdg_surface.set_window_geometry(0, 0, 413, 200);
        window.surface.attach(Some(&red), 0, 0);
        window.surface.damage(0, 0, 413, 200);
        window.surface.commit();
        client.roundtrip();
        session.wait_for_pixel(700 - 413, 150, RED);
        assert_ne!(
            session.probe(700 + 5, 150),
            RED,
            "the window is drawn past the right edge the resize holds"
        );
    });
}

#[test]
fn a_top_edge_held_keeps_the_bottom_edge() {
    let (plugin, hooks) = Plugin::new();
    Session::start_with_plugin(hooks).run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let (window, node) = placed(&plugin, &mut client);
        write_rect(&plugin, node, (300.0, 70.0, 400.0, 230.0), Some(&["top"]));
        draw_less(&mut client, &window, (400, 230), (0, 9));
        plugin.wait_published(node, "y", &number(300.0 - 221.0));
        assert_eq!(
            plugin.published(node, "x"),
            Some(number(300.0)),
            "the left side is not held"
        );
    });
}

#[test]
fn resize_edges_is_cleared_when_the_window_unmaps() {
    let (plugin, hooks) = Plugin::new();
    Session::start_with_plugin(hooks).run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let (window, node) = placed(&plugin, &mut client);
        plugin.write(node, &[("resize_edges", edges(&["left"]))]);
        window.surface.attach(None, 0, 0);
        window.surface.commit();
        client.roundtrip();
        plugin.wait_published(node, "resize_edges", &edges(&[]));
    });
}

#[test]
fn resize_edges_is_cleared_when_the_plugin_lets_go_of_the_tree() {
    let (plugin, hooks) = Plugin::new();
    Session::start_with_plugin(hooks).run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let (_window, node) = placed(&plugin, &mut client);
        plugin.write(node, &[("resize_edges", edges(&["left", "top"]))]);
        plugin.detach();
        plugin.wait_published(node, "resize_edges", &edges(&[]));
    });
}
