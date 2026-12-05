//! The window a nested session opens on its host, and who draws its frame.
//!
//! A nested session asks its host to draw the window's frame (`xdg-decoration`, server-side) and has the host's frame when
//! it is offered. Gnoblin draws no frame of its own, so a host that does not draw one shows the window bare, the size of
//! the session's output. Every test here runs the real [`Nested`] backend against a real `gnoblin-wayland` host, so what
//! the host sends back is what a compositor sends, and what the test reads is what a person would see: the host's own
//! window rectangle, its screenshot, and the pointer positions the session is handed.
//!
//! | The host answers                                   | Test                                                                  |
//! | -------------------------------------------------- | --------------------------------------------------------------------- |
//! | server-side (a plugin declares decorations)         | `a_host_that_answers_server_side_draws_the_frame_and_was_asked_for_it` |
//! | client-side (the default of a host with no plugin) | `a_host_that_answers_client_side_shows_the_output_bare`                |
//! | client-side, with a plugin holding the tree        | `the_session_asks_for_a_server_side_frame_when_the_host_refuses`       |
//! | nothing: the host has no `xdg-decoration`          | `a_host_without_xdg_decoration_shows_the_output_bare`                  |

use std::thread;
use std::time::{Duration, Instant};

use gnoblin_backend::nested::{DecorationAnswer, Nested, NestedConfig};
use gnoblin_backend::{Backend, BackendEvent, InputEvent};
use gnoblin_render::transaction::TreeValue;
use gnoblin_types::{DeviceId, Point};

use gnoblin_wayland_testkit::stock;
mod nested_host;
use nested_host::*;

use gnoblin_wayland_testkit::session;
use session::plugin::Plugin;

fn text(value: &str) -> TreeValue {
    TreeValue::Text(value.to_owned())
}

/// Pumps the session for `duration`, so what the host sent is read and what the session answers is sent. What the
/// session reported meanwhile is returned.
fn pump_for(nested: &mut Nested, probe: &mut Probe, duration: Duration) -> Vec<BackendEvent> {
    let end = Instant::now() + duration;
    let mut events = Vec::new();
    while Instant::now() < end {
        nested.roundtrip().expect("the host answers a round trip");
        events.extend(nested.dispatch(probe));
        thread::sleep(Duration::from_millis(5));
    }
    events
}

/// Puts the host's pointer at `at` and lets the session hear of it.
fn point_at(host: &Handle, nested: &mut Nested, probe: &mut Probe, at: Point) -> Vec<BackendEvent> {
    host.control.inject_input(InputEvent::PointerMotion {
        device: DeviceId::VIRTUAL,
        output: window_owner(host),
        position: at,
    });
    pump_for(nested, probe, Duration::from_millis(80))
}

/// A point of the window `window`, given from its top left corner.
fn from_corner(window: &gnoblin_wayland::ObservedWindow, dx: i32, dy: i32) -> Point {
    Point::new(window.geometry.x + dx, window.geometry.y + dy)
}

/// The host's one mapped window.
fn mapped_window(host: &Handle) -> gnoblin_wayland::ObservedWindow {
    host.wait_for(|observation| observation.only().is_some_and(|window| window.mapped))
        .only()
        .expect("one mapped window")
        .clone()
}

#[test]
fn a_host_that_answers_server_side_draws_the_frame_and_was_asked_for_it() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |host| {
        plugin.attach();
        plugin.declare_decorations(true);
        plugin.wait_decorations_declared(true);

        let mut nested = Nested::connect(&NestedConfig::new(host.socket())).expect("the session connects");
        let mut probe = Probe::drawing(RED);
        let output = only_output(&nested);
        draw(&mut nested, &mut probe);

        let node = plugin.wait_window_node();
        plugin.wait_published(node, "decoration_wanted", &text("server"));
        plugin.wait_published(node, "decoration", &text("server"));
        assert_eq!(
            nested.decoration_answer(output.id),
            Some(DecorationAnswer::Server),
            "the host told the window it draws the frame"
        );
        assert_eq!(
            extent(&mapped_window(host)),
            output.logical_size(),
            "the window is the output exactly: the host, or the plugin it runs, draws the frame around it"
        );
    });
}

#[test]
fn a_host_that_answers_client_side_shows_the_output_bare() {
    let session = Session::start();
    session.run(|host| {
        let mut nested = Nested::connect(&NestedConfig::new(host.socket())).expect("the session connects");
        let mut probe = Probe::drawing(RED);
        draw(&mut nested, &mut probe);
        let window = mapped_window(host);
        let output = only_output(&nested);
        assert_eq!(
            nested.decoration_answer(output.id),
            Some(DecorationAnswer::Client),
            "a host with no plugin holding the tree cannot promise a frame"
        );
        assert_eq!(
            extent(&window),
            output.logical_size(),
            "Gnoblin draws no frame of its own: the window is the output exactly"
        );
        // The session's pixels start at the window's own corner: nothing is drawn around them.
        host.wait_for_colour(window_owner(host), from_corner(&window, 0, 0), RED_PIXEL);
        // And a point of the window is the same point of the session's output, with no frame to offset it.
        point_at(host, &mut nested, &mut probe, from_corner(&window, 10, 20));
        pump_until(&mut nested, &mut probe, |probe| {
            probe
                .motions()
                .iter()
                .any(|(on, at)| *on == output.id && *at == Point::new(10, 20))
        });
    });
}

#[test]
fn the_session_asks_for_a_server_side_frame_when_the_host_refuses() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |host| {
        // The plugin holds the tree and draws no decorations: the host answers client-side.
        plugin.attach();
        let mut nested = Nested::connect(&NestedConfig::new(host.socket())).expect("the session connects");
        let mut probe = Probe::drawing(RED);
        let output = only_output(&nested);
        draw(&mut nested, &mut probe);

        let node = plugin.wait_window_node();
        plugin.wait_published(node, "decoration_wanted", &text("server"));
        assert_ne!(
            plugin.published(node, "decoration"),
            Some(text("server")),
            "the host promised no frame"
        );
        assert_eq!(nested.decoration_answer(output.id), Some(DecorationAnswer::Client));
        assert_eq!(extent(&mapped_window(host)), output.logical_size());
    });
}

#[test]
fn a_host_without_xdg_decoration_shows_the_output_bare() {
    let session = Session::start_without_decoration();
    session.run(|host| {
        let mut nested = Nested::connect(&NestedConfig::new(host.socket())).expect("the session connects");
        let mut probe = Probe::drawing(RED);
        let output = only_output(&nested);
        draw(&mut nested, &mut probe);
        assert_eq!(
            nested.decoration_answer(output.id),
            None,
            "a host with no protocol answers nothing"
        );
        assert_eq!(extent(&mapped_window(host)), output.logical_size());
    });
}
