//! `zwlr_layer_shell_v1` against a real client.
//!
//! Each test connects a real `wayland-client` — a bar on the session socket — and
//! asserts on what the client was configured with and on what the session published,
//! because a bar's contract is its configure size and the work area it leaves behind.
//! The failure modes are the ones at the top of `protocols::zwlr_layer_shell_v1`.
//!
//! The tests after `a_disconnected_output_reserves_nothing` pin what deleting the layer registry
//! (lane 8C) must not change. The registry recorded every layer surface under a
//! name and read none of it back, so a surface's layer, its zone, its keyboard and its popups are the protocol's
//! alone. Each of these passes on the tree before the registry went and on the tree after it.

use gnoblin_wayland_testkit::session;

use std::thread;
use std::time::{Duration, Instant};

use gnoblin_render::transaction::TreeValue;
use gnoblin_types::{Insets, Rect};
use session::plugin::Plugin;
use session::{Client, LayerWindow, PopupPlace, Session, TIMEOUT};
use wayland_protocols::xdg::shell::client::xdg_positioner;
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};

/// Binds the layer shell, which the session socket advertises.
fn plugin(client: &mut Client) -> zwlr_layer_shell_v1::ZwlrLayerShellV1 {
    client
        .globals
        .bind(&client.qh, 1..=5, ())
        .expect("a client on the session socket sees zwlr_layer_shell_v1")
}

/// Commits a bar the way a plugin does: attributes first, then the first commit.
fn commit_bar(
    client: &mut Client,
    bar: &LayerWindow,
    size: (u32, u32),
    anchor: zwlr_layer_surface_v1::Anchor,
    zone: i32,
) {
    bar.layer_surface.set_size(size.0, size.1);
    bar.layer_surface.set_anchor(anchor);
    bar.layer_surface.set_exclusive_zone(zone);
    bar.layer_surface
        .set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::None);
    bar.surface.commit();
    client.roundtrip();
}

/// Waits for the client's last configure to carry a size.
fn wait_configure(client: &mut Client, size: (u32, u32)) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        client.roundtrip();
        if client.state.layer_size == Some(size) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the bar was never configured {}x{}; last {:?}",
            size.0,
            size.1,
            client.state.layer_size
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// The anchors of a bar that spans the top of an output.
fn across_the_top() -> zwlr_layer_surface_v1::Anchor {
    zwlr_layer_surface_v1::Anchor::Top | zwlr_layer_surface_v1::Anchor::Left | zwlr_layer_surface_v1::Anchor::Right
}

/// Maps a bar across the top of the 1024 wide output the way a plugin does: its attributes and first commit, the
/// configure the compositor answers with, the acknowledgement, and a buffer of the configured size.
fn map_bar(
    client: &mut Client,
    namespace: &str,
    layer: zwlr_layer_shell_v1::Layer,
    height: u32,
    zone: i32,
) -> LayerWindow {
    let plugin = plugin(client);
    let mut bar = client.layer_surface(&plugin, namespace, layer);
    commit_bar(client, &bar, (0, height), across_the_top(), zone);
    wait_configure(client, (1024, height));
    bar.ack(client);
    client.attach_buffer(&bar.surface, 1024, i32::try_from(height).expect("a small height"));
    bar
}

/// Maps a bar across the top of the 1024 wide output as [`map_bar`] does, placed `margin` pixels in from the top and from
/// each side, with an exclusive zone of its height: what Waybar asks for with `margin-top`, `margin-left` and
/// `margin-right`.
fn map_bar_with_margin(client: &mut Client, namespace: &str, height: u32, margin: i32) -> LayerWindow {
    let plugin = plugin(client);
    let mut bar = client.layer_surface(&plugin, namespace, zwlr_layer_shell_v1::Layer::Top);
    bar.layer_surface.set_margin(margin, margin, 0, margin);
    commit_bar(
        client,
        &bar,
        (0, height),
        across_the_top(),
        i32::try_from(height).expect("a small height"),
    );
    let width = 1024 - 2 * u32::try_from(margin).expect("a margin of 0 or more");
    wait_configure(client, (width, height));
    bar.ack(client);
    client.attach_buffer(
        &bar.surface,
        i32::try_from(width).expect("a small width"),
        i32::try_from(height).expect("a small height"),
    );
    bar
}

/// Maps a surface of `size` on the `top` layer, anchored to `anchor` with the zone `zone`, and with `edge` named as its
/// exclusive edge when there is one. `configured` is the size the compositor answers with.
fn map_surface(
    client: &mut Client,
    namespace: &str,
    size: (u32, u32),
    anchor: zwlr_layer_surface_v1::Anchor,
    zone: i32,
    edge: Option<zwlr_layer_surface_v1::Anchor>,
    configured: (u32, u32),
) -> LayerWindow {
    let plugin = plugin(client);
    let mut surface = client.layer_surface(&plugin, namespace, zwlr_layer_shell_v1::Layer::Top);
    if let Some(edge) = edge {
        surface.layer_surface.set_exclusive_edge(edge);
    }
    commit_bar(client, &surface, size, anchor, zone);
    wait_configure(client, configured);
    surface.ack(client);
    client.attach_buffer(
        &surface.surface,
        i32::try_from(configured.0).expect("a small width"),
        i32::try_from(configured.1).expect("a small height"),
    );
    surface
}

/// Maps a 40 high prompt across the top of the output that asks for the keyboard exclusively.
fn map_prompt(client: &mut Client, namespace: &str, layer: zwlr_layer_shell_v1::Layer) -> LayerWindow {
    let plugin = plugin(client);
    let mut prompt = client.layer_surface(&plugin, namespace, layer);
    prompt.layer_surface.set_size(0, 40);
    prompt.layer_surface.set_anchor(across_the_top());
    prompt
        .layer_surface
        .set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive);
    prompt.surface.commit();
    client.roundtrip();
    wait_configure(client, (1024, 40));
    prompt.ack(client);
    client.attach_buffer(&prompt.surface, 1024, 40);
    prompt
}

#[test]
fn a_bar_is_configured_at_its_anchor_and_size() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let plugin = plugin(&mut client);
        let mut bar = client.layer_surface(&plugin, "org.gnoblin.TestBar", zwlr_layer_shell_v1::Layer::Top);
        commit_bar(
            &mut client,
            &bar,
            (0, 30),
            zwlr_layer_surface_v1::Anchor::Top
                | zwlr_layer_surface_v1::Anchor::Left
                | zwlr_layer_surface_v1::Anchor::Right,
            30,
        );
        // Anchored to both horizontal edges with a zero width: the compositor decides
        // the width, which is the output's.
        wait_configure(&mut client, (1024, 30));
        bar.ack(&mut client);
        client.attach_buffer(&bar.surface, 1024, 30);
        bar.layer_surface.set_exclusive_zone(30);

        let observation = session.wait_for(|observation| {
            observation
                .layer("org.gnoblin.TestBar")
                .is_some_and(|layer| layer.mapped)
        });
        let layer = observation.layer("org.gnoblin.TestBar").expect("the bar is published");
        assert_eq!(layer.rect, gnoblin_types::Rect::new(0, 0, 1024, 30), "the bar's strip");
        assert_eq!(layer.layer, "top", "the layer it asked for");
        assert_eq!(layer.exclusive, 30, "the zone it reserves");
    });
}

#[test]
fn a_bar_takes_nothing_off_the_room_a_maximised_window_gets() {
    let session = Session::start();
    session.run(|session| {
        let mut plugin_client = Client::connect(session.socket());
        let mut app = Client::connect(session.socket());

        let window = app.map_window("org.gnoblin.Window", "Window");
        window.toplevel.set_maximized();
        app.roundtrip();
        let deadline = Instant::now() + TIMEOUT;
        while app.state.height != 768 {
            app.roundtrip();
            assert!(
                Instant::now() < deadline,
                "the window was never maximised: {:?}",
                (app.state.width, app.state.height)
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(app.state.width, 1024, "a maximised window is the work area's width");

        let plugin = plugin(&mut plugin_client);
        let mut bar = plugin_client.layer_surface(&plugin, "org.gnoblin.TestBar", zwlr_layer_shell_v1::Layer::Top);
        commit_bar(
            &mut plugin_client,
            &bar,
            (0, 30),
            zwlr_layer_surface_v1::Anchor::Top
                | zwlr_layer_surface_v1::Anchor::Left
                | zwlr_layer_surface_v1::Anchor::Right,
            30,
        );
        wait_configure(&mut plugin_client, (1024, 30));
        bar.ack(&mut plugin_client);
        plugin_client.attach_buffer(&bar.surface, 1024, 30);

        // The bar's strip is a fact the compositor publishes (`reserved`): nothing takes it off the maximised window, which a
        // plugin that keeps windows off bars (`safe-areas`) does.
        session.wait_for(|observation| {
            observation
                .layer("org.gnoblin.TestBar")
                .is_some_and(|layer| layer.mapped && layer.exclusive == 30)
        });
        for _ in 0..20 {
            app.roundtrip();
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            (app.state.width, app.state.height),
            (1024, 768),
            "the window still fills the output"
        );
        let observation = session.windows();
        let managed = observation.only().expect("one window");
        assert_eq!(
            managed.geometry.height, 768,
            "the window manager's geometry is the same"
        );
    });
}

#[test]
fn a_bar_that_disappears_leaves_a_maximised_window_as_it_was() {
    let session = Session::start();
    session.run(|session| {
        let mut plugin_client = Client::connect(session.socket());
        let mut app = Client::connect(session.socket());
        let window = app.map_window("org.gnoblin.Window", "Window");
        window.toplevel.set_maximized();
        app.roundtrip();
        session.wait_for(|observation| observation.only().is_some_and(|window| window.geometry.height == 768));

        let plugin = plugin(&mut plugin_client);
        let mut bar = plugin_client.layer_surface(&plugin, "org.gnoblin.TestBar", zwlr_layer_shell_v1::Layer::Top);
        commit_bar(
            &mut plugin_client,
            &bar,
            (0, 30),
            zwlr_layer_surface_v1::Anchor::Top
                | zwlr_layer_surface_v1::Anchor::Left
                | zwlr_layer_surface_v1::Anchor::Right,
            30,
        );
        wait_configure(&mut plugin_client, (1024, 30));
        bar.ack(&mut plugin_client);
        plugin_client.attach_buffer(&bar.surface, 1024, 30);
        // The bar's strip is a fact the compositor publishes; nothing takes it off the maximised window.
        session.wait_for(|observation| {
            observation
                .layer("org.gnoblin.TestBar")
                .is_some_and(|layer| layer.mapped)
        });
        session.wait_for(|observation| observation.only().is_some_and(|window| window.geometry.height == 768));

        // The bar exits without saying anything about its zone.
        bar.layer_surface.destroy();
        bar.surface.destroy();
        plugin_client.roundtrip();

        let observation = session.wait_for(|observation| {
            observation.only().is_some_and(|window| window.geometry.height == 768) && observation.layers().is_empty()
        });
        assert!(
            observation.layer("org.gnoblin.TestBar").is_none(),
            "the bar left the published list"
        );
    });
}

#[test]
fn a_zero_size_surface_with_no_anchors_is_a_client_error() {
    let session = Session::start();
    session.run(|session| {
        let mut offender = Client::connect(session.socket());
        let plugin = plugin(&mut offender);
        let bar = offender.layer_surface(&plugin, "org.gnoblin.NoAnchors", zwlr_layer_shell_v1::Layer::Top);
        bar.layer_surface.set_size(0, 0);
        bar.layer_surface.set_anchor(zwlr_layer_surface_v1::Anchor::empty());
        bar.surface.commit();

        // The protocol has no answer for "cover everything without anchors", so the
        // commit is a protocol error on that connection and only that connection.
        let deadline = Instant::now() + TIMEOUT;
        loop {
            match offender.queue.roundtrip(&mut offender.state) {
                Err(_) => break,
                Ok(_) => {
                    assert!(Instant::now() < deadline, "the offending client was never disconnected");
                    thread::sleep(Duration::from_millis(5));
                }
            }
        }
        // The client sees its error before the server has finished tearing the refused surface
        // down: the layer is removed from `layer_destroyed`, which runs on the server thread once
        // the disconnect is processed. So wait for the entry to go rather than reading it once,
        // which raced that teardown. A surface that is never removed times out with its state.
        session.wait_for(|observation| observation.layers().is_empty());

        // The session and every other client keep working.
        let mut app = Client::connect(session.socket());
        let _window = app.map_window("org.gnoblin.Window", "Window");
        session.wait_for(|observation| observation.only().is_some_and(|window| window.mapped));
    });
}

#[test]
fn an_exclusive_surface_keeps_the_keyboard() {
    let session = Session::start();
    session.run(|session| {
        let mut bar_client = Client::connect(session.socket());
        let plugin = plugin(&mut bar_client);
        let mut bar = bar_client.layer_surface(&plugin, "org.gnoblin.Prompt", zwlr_layer_shell_v1::Layer::Overlay);
        bar.layer_surface.set_size(0, 40);
        bar.layer_surface.set_anchor(
            zwlr_layer_surface_v1::Anchor::Top
                | zwlr_layer_surface_v1::Anchor::Left
                | zwlr_layer_surface_v1::Anchor::Right,
        );
        bar.layer_surface
            .set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive);
        bar.surface.commit();
        bar_client.roundtrip();
        wait_configure(&mut bar_client, (1024, 40));
        bar.ack(&mut bar_client);
        bar_client.attach_buffer(&bar.surface, 1024, 40);
        bar_client.wait_until("the keyboard", |state| state.keyboard_enters >= 1);

        // A window maps afterwards and does not take the keyboard from it.
        let mut app = Client::connect(session.socket());
        let _window = app.map_window("org.gnoblin.Window", "Window");
        session.wait_for(|observation| observation.only().is_some_and(|window| window.mapped));
        bar_client.roundtrip();
        assert_eq!(
            bar_client.state.keyboard_enters, 1,
            "the exclusive surface kept the keyboard"
        );
        assert_eq!(app.state.keyboard_enters, 0, "the new window never had it");
    });
}

#[test]
fn a_disconnected_output_reserves_nothing() {
    let (session, outputs) = Session::start_detached();
    session.run(move |session| {
        let mut plugin_client = Client::connect(session.socket());
        let plugin = plugin(&mut plugin_client);
        let mut bar = plugin_client.layer_surface(&plugin, "org.gnoblin.TestBar", zwlr_layer_shell_v1::Layer::Top);
        commit_bar(
            &mut plugin_client,
            &bar,
            (0, 30),
            zwlr_layer_surface_v1::Anchor::Top
                | zwlr_layer_surface_v1::Anchor::Left
                | zwlr_layer_surface_v1::Anchor::Right,
            30,
        );
        wait_configure(&mut plugin_client, (1024, 30));
        bar.ack(&mut plugin_client);
        plugin_client.attach_buffer(&bar.surface, 1024, 30);
        session.wait_for(|observation| !observation.layers().is_empty());

        let output = session.windows().outputs().first().copied().expect("an output");
        outputs.disconnect_output(output);
        session.wait_for(|observation| observation.outputs().is_empty());

        // The output comes back, and its work area is whole again: the old bar's strip
        // did not survive the output it belonged to.
        outputs
            .connect_output(
                gnoblin_backend::headless::DEFAULT_CONNECTOR,
                gnoblin_backend::headless::DEFAULT_MODE,
                gnoblin_types::Scale::IDENTITY,
            )
            .expect("a 1024x768 output");
        session.wait_for(|observation| observation.outputs().len() == 1);

        let mut app = Client::connect(session.socket());
        let window = app.map_window("org.gnoblin.Window", "Window");
        window.toplevel.set_maximized();
        app.roundtrip();
        let deadline = Instant::now() + TIMEOUT;
        while (app.state.width, app.state.height) != (1024, 768) {
            app.roundtrip();
            assert!(
                Instant::now() < deadline,
                "the new output kept a stale reservation: {:?}",
                (app.state.width, app.state.height)
            );
            thread::sleep(Duration::from_millis(5));
        }
    });
}

#[test]
fn a_surface_that_changes_layer_is_published_in_the_one_it_moved_to() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let bar = map_bar(
            &mut client,
            "org.gnoblin.TestBar",
            zwlr_layer_shell_v1::Layer::Bottom,
            30,
            30,
        );
        let observation = session.wait_for(|observation| {
            observation
                .layer("org.gnoblin.TestBar")
                .is_some_and(|layer| layer.mapped)
        });
        let layer = observation.layer("org.gnoblin.TestBar").expect("the bar is published");
        assert_eq!(layer.layer, "bottom", "the layer it asked for");

        // The plugin raises its bar: the next commit carries the new layer and nothing else about the surface moves.
        bar.layer_surface.set_layer(zwlr_layer_shell_v1::Layer::Overlay);
        bar.surface.commit();
        client.roundtrip();
        let observation = session.wait_for(|observation| {
            observation
                .layer("org.gnoblin.TestBar")
                .is_some_and(|layer| layer.layer == "overlay")
        });
        let layer = observation
            .layer("org.gnoblin.TestBar")
            .expect("the bar is still published");
        assert_eq!(
            observation.layers().len(),
            1,
            "the surface changed layer, it did not gain a second entry"
        );
        assert_eq!(
            layer.rect,
            gnoblin_types::Rect::new(0, 0, 1024, 30),
            "the strip it occupies"
        );
        assert_eq!(layer.exclusive, 30, "the zone it reserves");
        assert!(layer.mapped, "it is still shown");
    });
}

#[test]
fn two_bars_in_one_namespace_each_publish_their_own_strip() {
    let session = Session::start();
    session.run(|session| {
        let mut app = Client::connect(session.socket());
        let window = app.map_window("org.gnoblin.Window", "Window");
        window.toplevel.set_maximized();
        app.roundtrip();
        session.wait_for(|observation| observation.only().is_some_and(|window| window.geometry.height == 768));

        // A namespace is the client's name for its surface. Two clients may use the same one, and the
        // compositor keeps both: each publishes its own strip.
        let mut first_client = Client::connect(session.socket());
        let mut second_client = Client::connect(session.socket());
        let first = map_bar(
            &mut first_client,
            "org.gnoblin.TestBar",
            zwlr_layer_shell_v1::Layer::Top,
            30,
            30,
        );
        let second = map_bar(
            &mut second_client,
            "org.gnoblin.TestBar",
            zwlr_layer_shell_v1::Layer::Top,
            20,
            20,
        );
        let observation = session.wait_for(|observation| {
            observation.layers().len() == 2 && observation.layers().iter().all(|layer| layer.mapped)
        });
        assert_eq!(
            observation.only().map(|window| window.geometry.height),
            Some(768),
            "the strips the bars reserve are facts: nothing takes them off the maximised window"
        );
        assert!(
            observation
                .layers()
                .iter()
                .all(|layer| layer.namespace == "org.gnoblin.TestBar" && layer.mapped),
            "both surfaces are published under the namespace they named"
        );
        let heights: Vec<u32> = observation.layers().iter().map(|layer| layer.rect.height).collect();
        assert_eq!(heights, [30, 20], "in the order they were created");

        // The first exits: its strip comes back and the second's stays.
        first.layer_surface.destroy();
        first.surface.destroy();
        first_client.roundtrip();
        session.wait_for(|observation| {
            observation.layers().len() == 1 && observation.only().is_some_and(|window| window.geometry.height == 768)
        });

        second.layer_surface.destroy();
        second.surface.destroy();
        second_client.roundtrip();
        session.wait_for(|observation| {
            observation.layers().is_empty() && observation.only().is_some_and(|window| window.geometry.height == 768)
        });
    });
}

#[test]
fn a_top_layer_surface_holds_the_keyboard_from_a_window_that_may_take_focus() {
    // The default session refuses a new window focus, which would make this test pass for the wrong reason.
    let session = Session::start_allowing_focus();
    session.run(|session| {
        let mut prompt_client = Client::connect(session.socket());
        let _prompt = map_prompt(
            &mut prompt_client,
            "org.gnoblin.Prompt",
            zwlr_layer_shell_v1::Layer::Top,
        );
        prompt_client.wait_until("the keyboard", |state| state.keyboard_enters >= 1);

        let mut app = Client::connect(session.socket());
        let _window = app.map_window("org.gnoblin.Window", "Window");
        session.wait_for(|observation| observation.only().is_some_and(|window| window.mapped));
        prompt_client.roundtrip();
        assert_eq!(
            prompt_client.state.keyboard_enters, 1,
            "the exclusive surface kept the keyboard"
        );
        assert_eq!(
            app.state.keyboard_enters, 0,
            "the window that may take focus never had it"
        );
    });
}

#[test]
fn a_bottom_layer_surface_does_not_hold_the_keyboard_from_a_window() {
    // The protocol grants exclusive focus only above the plugin layer, so a bottom surface's request is not one.
    let session = Session::start_allowing_focus();
    session.run(|session| {
        let mut wallpaper_client = Client::connect(session.socket());
        let _wallpaper = map_prompt(
            &mut wallpaper_client,
            "org.gnoblin.Wallpaper",
            zwlr_layer_shell_v1::Layer::Bottom,
        );

        let mut app = Client::connect(session.socket());
        let _window = app.map_window("org.gnoblin.Window", "Window");
        app.wait_until("the keyboard", |state| state.keyboard_enters >= 1);
        wallpaper_client.roundtrip();
        assert_eq!(
            wallpaper_client.state.keyboard_enters, 0,
            "the bottom surface never held the keyboard"
        );
    });
}

#[test]
fn a_popup_of_a_bar_is_placed_against_the_bar() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let bar = map_bar(
            &mut client,
            "org.gnoblin.TestBar",
            zwlr_layer_shell_v1::Layer::Top,
            30,
            30,
        );
        session.wait_for(|observation| {
            observation
                .layer("org.gnoblin.TestBar")
                .is_some_and(|layer| layer.mapped)
        });

        // A menu 100 wide and 20 high whose corner is at (500, 5) in the bar: the compositor tells the client
        // where the positioner put it, measured from the bar's own origin.
        let popup = client.layer_popup(&bar, &PopupPlace::at(500, 5, (100, 20)));
        assert_eq!(client.state.popup_placed, Some((500, 5, 100, 20)));
        assert!(!client.state.popup_done, "a popup of a live bar is not dismissed");
        popup.popup.destroy();
        popup.xdg_surface.destroy();
        popup.surface.destroy();
        client.roundtrip();
        assert!(
            session
                .windows()
                .layer("org.gnoblin.TestBar")
                .is_some_and(|layer| layer.mapped),
            "closing the menu leaves the bar where it was"
        );
    });
}

#[test]
fn a_popup_of_a_bar_that_is_repositioned_stays_inside_the_bar() {
    let session = Session::start();
    session.run(|session| {
        let mut client = Client::connect(session.socket());
        let bar = map_bar(
            &mut client,
            "org.gnoblin.TestBar",
            zwlr_layer_shell_v1::Layer::Top,
            30,
            30,
        );
        session.wait_for(|observation| {
            observation
                .layer("org.gnoblin.TestBar")
                .is_some_and(|layer| layer.mapped)
        });
        let popup = client.layer_popup(&bar, &PopupPlace::at(500, 5, (100, 20)));

        // The menu is asked to sit lower, with room to slide: a popup whose root is a layer surface is kept
        // inside that surface's own rectangle, not inside the whole monitor, so it slides up to the bar's
        // bottom edge instead of hanging 10 below it.
        let lower = PopupPlace {
            constraint_adjustment: xdg_positioner::ConstraintAdjustment::SlideY,
            ..PopupPlace::at(500, 20, (100, 20))
        };
        let positioner = client.positioner(&lower);
        popup.popup.reposition(&positioner, 7);
        positioner.destroy();
        client.wait_until("the repositioned popup", |state| state.popup_repositioned == Some(7));
        assert_eq!(client.state.popup_placed, Some((500, 10, 100, 20)));
    });
}

// The plugin host places a layer surface itself (`placement_override` on its node). The client is configured at
// the plugin's size as the protocol says, the work area follows the strip the plugin chose, and the compositor places the
// surface again the moment the plugin lets go.

fn text(value: &str) -> TreeValue {
    TreeValue::Text(value.to_owned())
}

fn number(value: f64) -> TreeValue {
    TreeValue::Double(value)
}

#[test]
fn a_layer_surfaces_node_says_what_the_client_asked_for_and_where_the_protocol_put_it() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let _bar = map_bar(
            &mut client,
            "org.gnoblin.TestBar",
            zwlr_layer_shell_v1::Layer::Top,
            30,
            30,
        );
        session.wait_for(|observation| {
            observation
                .layer("org.gnoblin.TestBar")
                .is_some_and(|layer| layer.mapped)
        });
        let node = plugin.wait_surface_node("layer");

        plugin.wait_published(node, "namespace", &text("org.gnoblin.TestBar"));
        plugin.wait_published(node, "layer", &text("top"));
        plugin.wait_published(
            node,
            "anchor",
            &TreeValue::ListText(vec!["top".to_owned(), "left".to_owned(), "right".to_owned()]),
        );
        plugin.wait_published(node, "requested_size", &TreeValue::ListDouble(vec![0.0, 30.0]));
        plugin.wait_published(node, "exclusive_zone", &number(30.0));
        plugin.wait_published(node, "mapped", &TreeValue::Bool(true));
        for (key, value) in [("x", 0.0), ("y", 0.0), ("width", 1024.0), ("height", 30.0)] {
            plugin.wait_published(node, key, &number(value));
        }
    });
}

#[test]
fn a_write_to_a_layer_surfaces_rectangle_without_the_override_is_not_honoured_and_is_written_back() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let _bar = map_bar(
            &mut client,
            "org.gnoblin.TestBar",
            zwlr_layer_shell_v1::Layer::Top,
            30,
            30,
        );
        session.wait_for(|observation| {
            observation
                .layer("org.gnoblin.TestBar")
                .is_some_and(|layer| layer.mapped)
        });
        let node = plugin.wait_surface_node("layer");
        plugin.wait_published(node, "width", &number(1024.0));

        plugin.write(node, &[("x", number(300.0)), ("width", number(400.0))]);
        plugin.wait_published(node, "x", &number(0.0));
        plugin.wait_published(node, "width", &number(1024.0));
        assert_eq!(
            session.windows().layer("org.gnoblin.TestBar").map(|layer| layer.rect),
            Some(Rect::new(0, 0, 1024, 30)),
            "the surface did not move"
        );
        assert_eq!(
            client.state.layer_size,
            Some((1024, 30)),
            "and its client was not told otherwise"
        );
    });
}

#[test]
fn a_plugin_that_places_a_layer_surface_sets_its_rectangle_its_configure_and_its_strip() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let _bar = map_bar(
            &mut client,
            "org.gnoblin.TestBar",
            zwlr_layer_shell_v1::Layer::Top,
            30,
            30,
        );
        let observation = session.wait_for(|observation| {
            observation
                .layer("org.gnoblin.TestBar")
                .is_some_and(|layer| layer.mapped)
        });
        assert_eq!(
            observation.layer("org.gnoblin.TestBar").map(|layer| layer.reserved),
            Some(Insets::new(30, 0, 0, 0)),
            "the control: the bar's own zone is the strip it takes"
        );
        let node = plugin.wait_surface_node("layer");

        plugin.write(
            node,
            &[
                ("placement_override", TreeValue::Bool(true)),
                ("x", number(100.0)),
                ("y", number(200.0)),
                ("width", number(400.0)),
                ("height", number(50.0)),
            ],
        );
        wait_configure(&mut client, (400, 50));
        let observation = session.wait_for(|observation| {
            observation
                .layer("org.gnoblin.TestBar")
                .is_some_and(|layer| layer.rect == Rect::new(100, 200, 400, 50))
        });
        assert_eq!(
            observation.layer("org.gnoblin.TestBar").map(|layer| layer.exclusive),
            Some(30),
            "the client's own exclusive zone is what it asked, whatever the plugin does with the strip"
        );

        // The strip the surface takes out of the work area is the plugin's to choose, and it may take none.
        plugin.write(node, &[("reserve", TreeValue::ListDouble(vec![0.0, 0.0, 0.0, 12.0]))]);
        session.wait_for(|observation| {
            observation.layer("org.gnoblin.TestBar").map(|layer| layer.reserved) == Some(Insets::new(0, 0, 0, 12))
        });
        plugin.write(node, &[("reserve", TreeValue::ListDouble(vec![0.0, 0.0, 0.0, 0.0]))]);
        session.wait_for(|observation| {
            observation.layer("org.gnoblin.TestBar").map(|layer| layer.reserved) == Some(Insets::ZERO)
        });
        plugin.write(node, &[("reserve", TreeValue::ListDouble(Vec::new()))]);
        session.wait_for(|observation| {
            observation.layer("org.gnoblin.TestBar").map(|layer| layer.reserved) == Some(Insets::new(30, 0, 0, 0))
        });

        // An axis the plugin leaves at 0 keeps the protocol's: the bar spans the output again, 40 high.
        plugin.write(
            node,
            &[
                ("width", number(0.0)),
                ("height", number(40.0)),
                ("x", number(0.0)),
                ("y", number(0.0)),
            ],
        );
        wait_configure(&mut client, (1024, 40));
    });
}

/// What the screen node says is reserved along the output's edges, as top, right, bottom, left.
fn reserved(top: f64, right: f64, bottom: f64, left: f64) -> TreeValue {
    TreeValue::ListDouble(vec![top, right, bottom, left])
}

#[test]
fn everything_reserved_on_an_output_adds_up_in_one_published_fact_and_each_reserver_gives_back_only_its_own() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let screen = plugin.wait_screen_nodes(1)[0];
        plugin.wait_published(screen, "reserved", &reserved(0.0, 0.0, 0.0, 0.0));

        // The std library writes the sum of the plugins' own bars on the screen's `reserve`; the compositor publishes the total.
        plugin.write(screen, &[("reserve", reserved(0.0, 0.0, 0.0, 48.0))]);
        plugin.wait_published(screen, "reserved", &reserved(0.0, 0.0, 0.0, 48.0));

        // A layer-shell bar on top adds its zone: a side bar and a top bar are two edges of one fact.
        let mut client = Client::connect(session.socket());
        let bar = map_bar(
            &mut client,
            "org.gnoblin.TestBar",
            zwlr_layer_shell_v1::Layer::Top,
            30,
            30,
        );
        plugin.wait_published(screen, "reserved", &reserved(30.0, 0.0, 0.0, 48.0));
        session.wait_for(|observation| {
            observation.layer("org.gnoblin.TestBar").map(|layer| layer.reserved) == Some(Insets::new(30, 0, 0, 0))
        });

        // A plugin's bar on the bar's own edge adds up with it.
        plugin.write(screen, &[("reserve", reserved(12.0, 0.0, 0.0, 48.0))]);
        plugin.wait_published(screen, "reserved", &reserved(42.0, 0.0, 0.0, 48.0));

        // The plugins' share goes back to nothing and the bar's stays.
        plugin.write(screen, &[("reserve", TreeValue::ListDouble(Vec::new()))]);
        plugin.wait_published(screen, "reserved", &reserved(30.0, 0.0, 0.0, 0.0));

        // The bar leaving gives back its own strip and not the plugins'.
        plugin.write(screen, &[("reserve", reserved(0.0, 20.0, 0.0, 0.0))]);
        plugin.wait_published(screen, "reserved", &reserved(30.0, 20.0, 0.0, 0.0));
        bar.layer_surface.destroy();
        bar.surface.destroy();
        client.roundtrip();
        plugin.wait_published(screen, "reserved", &reserved(0.0, 20.0, 0.0, 0.0));

        // A plugin host that lets go of the tree takes what it reserved with it.
        plugin.detach();
        plugin.wait_published(screen, "reserve", &TreeValue::ListDouble(Vec::new()));
        plugin.wait_published(screen, "reserved", &reserved(0.0, 0.0, 0.0, 0.0));
    });
}

#[test]
fn a_bar_with_a_margin_reserves_its_zone_and_the_margin_on_its_edge() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let screen = plugin.wait_screen_nodes(1)[0];
        plugin.wait_published(screen, "reserved", &reserved(0.0, 0.0, 0.0, 0.0));

        // A bar 6 pixels down and in from each side, with a zone of its height: the top 38 pixels are reserved, the margin on
        // its anchored edge with the zone, and the side margins reserve nothing.
        let mut client = Client::connect(session.socket());
        let bar = map_bar_with_margin(&mut client, "org.gnoblin.TestBar", 32, 6);
        plugin.wait_published(screen, "reserved", &reserved(38.0, 0.0, 0.0, 0.0));
        let observation = session.wait_for(|observation| {
            observation
                .layer("org.gnoblin.TestBar")
                .is_some_and(|layer| layer.mapped && layer.reserved == Insets::new(38, 0, 0, 0))
        });
        let layer = observation.layer("org.gnoblin.TestBar").expect("the bar is published");
        assert_eq!(layer.rect, Rect::new(6, 6, 1012, 32), "the bar sits inside its margins");
        assert_eq!(layer.exclusive, 32, "the zone is what the client asked for");

        // A second bar on the same edge sits below the first bar's margin, zone and all, and adds its own strip.
        let mut second_client = Client::connect(session.socket());
        let _second = map_bar(
            &mut second_client,
            "org.gnoblin.SecondBar",
            zwlr_layer_shell_v1::Layer::Top,
            20,
            20,
        );
        plugin.wait_published(screen, "reserved", &reserved(58.0, 0.0, 0.0, 0.0));
        let observation = session.wait_for(|observation| {
            observation
                .layer("org.gnoblin.SecondBar")
                .is_some_and(|layer| layer.mapped && layer.rect == Rect::new(0, 38, 1024, 20))
        });
        assert_eq!(
            observation.layer("org.gnoblin.SecondBar").map(|layer| layer.reserved),
            Some(Insets::new(20, 0, 0, 0)),
            "a bar with no margin reserves its zone"
        );

        // The first bar goes: its 38 pixels come back and the second moves up to the edge.
        bar.layer_surface.destroy();
        bar.surface.destroy();
        client.roundtrip();
        plugin.wait_published(screen, "reserved", &reserved(20.0, 0.0, 0.0, 0.0));
        session.wait_for(|observation| {
            observation
                .layer("org.gnoblin.SecondBar")
                .is_some_and(|layer| layer.rect == Rect::new(0, 0, 1024, 20))
        });
    });
}

#[test]
fn a_side_dock_reserves_its_side_and_a_corner_only_the_edge_it_names() {
    use zwlr_layer_surface_v1::Anchor;
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let screen = plugin.wait_screen_nodes(1)[0];
        plugin.wait_published(screen, "reserved", &reserved(0.0, 0.0, 0.0, 0.0));
        let reserves = |namespace: &str, insets: Insets| {
            session.wait_for(|observation| {
                observation
                    .layer(namespace)
                    .is_some_and(|layer| layer.mapped && layer.reserved == insets)
            });
        };

        // A dock down the left side, anchored to the top and bottom too, and one down the right side: each reserves its
        // width along its own side.
        let mut client = Client::connect(session.socket());
        let left = Anchor::Top | Anchor::Bottom | Anchor::Left;
        let _left = map_surface(&mut client, "org.gnoblin.LeftDock", (48, 0), left, 48, None, (48, 768));
        plugin.wait_published(screen, "reserved", &reserved(0.0, 0.0, 0.0, 48.0));
        reserves("org.gnoblin.LeftDock", Insets::new(0, 0, 0, 48));
        let right = Anchor::Top | Anchor::Bottom | Anchor::Right;
        let _right = map_surface(
            &mut client,
            "org.gnoblin.RightDock",
            (40, 0),
            right,
            40,
            None,
            (40, 768),
        );
        plugin.wait_published(screen, "reserved", &reserved(0.0, 40.0, 0.0, 48.0));
        reserves("org.gnoblin.RightDock", Insets::new(0, 40, 0, 0));

        // A surface in the top-right corner that names no edge reserves nothing.
        let corner = Anchor::Top | Anchor::Right;
        let _bare = map_surface(
            &mut client,
            "org.gnoblin.Corner",
            (200, 30),
            corner,
            30,
            None,
            (200, 30),
        );
        reserves("org.gnoblin.Corner", Insets::ZERO);
        plugin.wait_published(screen, "reserved", &reserved(0.0, 40.0, 0.0, 48.0));

        // One that names the top edge reserves its zone along the top.
        let named = map_surface(
            &mut client,
            "org.gnoblin.NamedCorner",
            (200, 30),
            corner,
            30,
            Some(Anchor::Top),
            (200, 30),
        );
        plugin.wait_published(screen, "reserved", &reserved(30.0, 40.0, 0.0, 48.0));
        reserves("org.gnoblin.NamedCorner", Insets::new(30, 0, 0, 0));

        // Naming the right edge instead moves its strip there on the next commit.
        named.layer_surface.set_exclusive_edge(Anchor::Right);
        named.surface.commit();
        client.roundtrip();
        plugin.wait_published(screen, "reserved", &reserved(0.0, 70.0, 0.0, 48.0));
        reserves("org.gnoblin.NamedCorner", Insets::new(0, 30, 0, 0));
    });
}

#[test]
fn a_layer_surface_goes_back_to_the_protocol_when_the_plugin_lets_go_or_stops_placing_it() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let _bar = map_bar(
            &mut client,
            "org.gnoblin.TestBar",
            zwlr_layer_shell_v1::Layer::Top,
            30,
            30,
        );
        session.wait_for(|observation| {
            observation
                .layer("org.gnoblin.TestBar")
                .is_some_and(|layer| layer.mapped)
        });
        let node = plugin.wait_surface_node("layer");
        let place = [
            ("placement_override", TreeValue::Bool(true)),
            ("x", number(10.0)),
            ("y", number(10.0)),
            ("width", number(300.0)),
            ("height", number(60.0)),
            ("reserve", TreeValue::ListDouble(vec![0.0, 0.0, 0.0, 5.0])),
        ];

        // The plugin writes false again: the compositor places it, and the node says so.
        plugin.write(node, &place);
        wait_configure(&mut client, (300, 60));
        plugin.write(node, &[("placement_override", TreeValue::Bool(false))]);
        wait_configure(&mut client, (1024, 30));
        session.wait_for(|observation| {
            observation.layer("org.gnoblin.TestBar").is_some_and(|layer| {
                layer.rect == Rect::new(0, 0, 1024, 30) && layer.reserved == Insets::new(30, 0, 0, 0)
            })
        });
        plugin.wait_published(node, "width", &number(1024.0));

        // The plugin detaches: what it wrote goes with it, so the next plugin starts from the protocol's own.
        plugin.write(node, &place);
        wait_configure(&mut client, (300, 60));
        plugin.detach();
        wait_configure(&mut client, (1024, 30));
        session.wait_for(|observation| {
            observation.layer("org.gnoblin.TestBar").is_some_and(|layer| {
                layer.rect == Rect::new(0, 0, 1024, 30) && layer.reserved == Insets::new(30, 0, 0, 0)
            })
        });
        plugin.wait_published(node, "placement_override", &TreeValue::Bool(false));
        plugin.wait_published(node, "reserve", &TreeValue::ListDouble(Vec::new()));
    });
}

#[test]
fn a_layer_surface_that_goes_takes_its_node_with_it() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let bar = map_bar(
            &mut client,
            "org.gnoblin.TestBar",
            zwlr_layer_shell_v1::Layer::Top,
            30,
            30,
        );
        let node = plugin.wait_surface_node("layer");
        bar.layer_surface.destroy();
        bar.surface.destroy();
        client.roundtrip();
        plugin.wait_destroyed(node);
    });
}
