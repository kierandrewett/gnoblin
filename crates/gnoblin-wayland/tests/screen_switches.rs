//! A plugin's `powered` and `black_out` on a screen node, in a real session: the headless backend records the power the
//! host applied, and the screenshot path reads back what the output shows.

use gnoblin_wayland_testkit::session;

use std::thread;
use std::time::{Duration, Instant};

use gnoblin_render::transaction::TreeValue;
use gnoblin_types::NodeId;
use session::plugin::Plugin;
use session::{Client, Handle, Session, TIMEOUT};

/// The window's colour as `wl_shm` stores it (blue, green, red, alpha), and as a screenshot reads it (red, green, blue,
/// alpha).
const RED_BGRA: [u8; 4] = [0, 0, 255, 255];
const RED: [u8; 4] = [255, 0, 0, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];

/// Where the plugin puts the window, and a point inside it.
const PLACE: [f64; 4] = [100.0, 100.0, 200.0, 150.0];
const INSIDE: (i32, i32) = (150, 150);

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Maps a red window, has the plugin place it, and waits until the output shows it. Answers the window's node, the
/// screen's node and the client, which must outlive the test's checks.
fn red_window(session: &Handle, plugin: &Plugin) -> (NodeId, NodeId, Client) {
    plugin.attach();
    let mut client = Client::connect(session.socket());
    let _window = client.map_solid_window("org.gnoblin.Lit", "Lit", (200, 150), RED_BGRA);
    let window = plugin.wait_window_node();
    plugin.write(
        window,
        &[
            ("x", TreeValue::Double(PLACE[0])),
            ("y", TreeValue::Double(PLACE[1])),
            ("width", TreeValue::Double(PLACE[2])),
            ("height", TreeValue::Double(PLACE[3])),
        ],
    );
    session.wait_for_pixel(INSIDE.0, INSIDE.1, RED);
    let screen = plugin.wait_screen_nodes(1)[0];
    (window, screen, client)
}

#[test]
fn a_screen_switched_off_keeps_its_place_and_its_windows_and_lights_again_with_its_picture() {
    let (plugin, hooks) = Plugin::new();
    let (session, backend) = Session::start_with_plugin_detached(hooks);
    session.run(move |session| {
        let (_window, screen, _client) = red_window(session, &plugin);
        let output = session.output();
        let before = session.windows();
        assert!(backend.power(output), "a new output is lit");

        plugin.write(screen, &[("powered", TreeValue::Bool(false))]);
        wait("the backend never switched the panel off", || !backend.power(output));
        let dark = session.windows();
        assert_eq!(
            format!("{:?}", dark.output_details()),
            format!("{:?}", before.output_details()),
            "the output keeps its place, its mode and its scale"
        );
        assert_eq!(
            dark.only().map(|window| window.geometry),
            before.only().map(|window| window.geometry),
            "no window moves while the panel is off"
        );

        plugin.write(screen, &[("powered", TreeValue::Bool(true))]);
        wait("the backend never lit the panel again", || backend.power(output));
        session.wait_for_pixel(INSIDE.0, INSIDE.1, RED);
    });
}

#[test]
fn a_blacked_out_screen_shows_black_until_the_plugin_clears_it() {
    let (plugin, hooks) = Plugin::new();
    let (session, backend) = Session::start_with_plugin_detached(hooks);
    session.run(move |session| {
        let (_window, screen, _client) = red_window(session, &plugin);
        let output = session.output();

        plugin.write(screen, &[("black_out", TreeValue::Bool(true))]);
        session.wait_for_pixel(INSIDE.0, INSIDE.1, BLACK);
        assert!(backend.power(output), "a black output stays lit");

        plugin.write(screen, &[("black_out", TreeValue::Bool(false))]);
        session.wait_for_pixel(INSIDE.0, INSIDE.1, RED);
    });
}

#[test]
fn a_plugin_that_lets_go_lights_the_outputs_it_switched_off_and_shows_the_desktop() {
    let (plugin, hooks) = Plugin::new();
    let (session, backend) = Session::start_with_plugin_detached(hooks);
    session.run(move |session| {
        let (_window, screen, _client) = red_window(session, &plugin);
        let output = session.output();
        plugin.write(
            screen,
            &[
                ("powered", TreeValue::Bool(false)),
                ("black_out", TreeValue::Bool(true)),
            ],
        );
        wait("the backend never switched the panel off", || !backend.power(output));
        session.wait_for_pixel(INSIDE.0, INSIDE.1, BLACK);

        // The plugin goes with the output dark and black: nobody is left to light it, so the compositor does.
        plugin.detach();
        wait("the compositor never lit the output the plugin left dark", || {
            backend.power(output)
        });
        session.wait_for_pixel(INSIDE.0, INSIDE.1, RED);
        plugin.wait_published(screen, "powered", &TreeValue::Bool(true));
        plugin.wait_published(screen, "black_out", &TreeValue::Bool(false));
    });
}
