//! An output's frame timing on its screen node, in a real session: the period's figures (`frame_draw_ms` and the other
//! `frame_*` numbers) are published while the output presents frames, and each presented frame is reported
//! (`frame_sequence`, `frame_last_*`) only while the plugin asks with `frame_events`.

use gnoblin_wayland_testkit::session;

use std::thread;
use std::time::{Duration, Instant};

use gnoblin_render::transaction::TreeValue;
use gnoblin_types::NodeId;
use session::plugin::Plugin;
use session::{Client, Handle, Session, TIMEOUT};

/// The window's colour as `wl_shm` stores it (blue, green, red, alpha).
const RED_BGRA: [u8; 4] = [0, 0, 255, 255];

fn wait<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(value) = found() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(5));
    }
}

fn number(value: Option<TreeValue>) -> Option<f64> {
    match value {
        Some(TreeValue::Double(number)) => Some(number),
        _ => None,
    }
}

/// Maps a window and answers its node, the screen's node and the client, which must outlive the test's checks.
fn session_with_a_window(session: &Handle, plugin: &Plugin) -> (NodeId, NodeId, Client) {
    plugin.attach();
    let mut client = Client::connect(session.socket());
    let _window = client.map_solid_window("org.gnoblin.Frames", "Frames", (200, 150), RED_BGRA);
    let window = plugin.wait_window_node();
    let screen = plugin.wait_screen_nodes(1)[0];
    (window, screen, client)
}

/// Moves the window `steps` times, a frame apart, so the output presents frames.
fn draw_frames(plugin: &Plugin, window: NodeId, steps: u32) {
    for step in 0..steps {
        plugin.write(window, &[("x", TreeValue::Double(f64::from(step % 50) * 4.0))]);
        thread::sleep(Duration::from_millis(16));
    }
}

#[test]
fn an_output_that_presents_frames_publishes_its_frame_figures() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        let (window, screen, _client) = session_with_a_window(session, &plugin);
        let presented = wait("the output never published its frame figures", || {
            draw_frames(&plugin, window, 4);
            number(plugin.published(screen, "frame_presented_total")).filter(|total| *total >= 2.0)
        });
        assert!(presented.fract() == 0.0, "a count of frames: {presented}");
        let draw = number(plugin.published(screen, "frame_draw_ms")).expect("a draw time is published with the count");
        let draw_max = number(plugin.published(screen, "frame_draw_max_ms")).expect("and the longest draw");
        assert!(
            draw >= 0.0 && draw_max >= draw,
            "the mean {draw} ms is at most the longest {draw_max} ms"
        );
        let missed = number(plugin.published(screen, "frame_missed_total")).expect("the missed count");
        assert!(missed <= presented, "{missed} missed of {presented} presented");
        assert!(
            plugin.published(screen, "frame_sequence").is_none(),
            "no frame is reported to a plugin that did not ask"
        );
    });
}

#[test]
fn frame_events_report_each_presented_frame_until_the_plugin_stops_asking() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        let (window, screen, _client) = session_with_a_window(session, &plugin);
        plugin.write(screen, &[("frame_events", TreeValue::Bool(true))]);
        let first = wait("no frame was reported", || {
            draw_frames(&plugin, window, 2);
            number(plugin.published(screen, "frame_sequence"))
        });
        let later = wait("a later frame was not reported", || {
            draw_frames(&plugin, window, 2);
            number(plugin.published(screen, "frame_sequence")).filter(|sequence| *sequence > first)
        });
        assert!(later > first);
        let presented_ms =
            number(plugin.published(screen, "frame_last_presented_ms")).expect("the frame's presentation time");
        assert!(presented_ms > 0.0, "a monotonic time: {presented_ms}");
        assert!(
            number(plugin.published(screen, "frame_last_draw_ms")).is_some_and(|draw| draw >= 0.0),
            "the frame's draw time"
        );
        assert!(
            matches!(plugin.published(screen, "frame_last_missed"), Some(TreeValue::Bool(_))),
            "whether it missed a refresh"
        );

        plugin.write(screen, &[("frame_events", TreeValue::Bool(false))]);
        // A frame drawn before the write landed may still be reported; after that, none is.
        draw_frames(&plugin, window, 4);
        let settled = plugin.published_all(screen, "frame_sequence").len();
        draw_frames(&plugin, window, 10);
        assert_eq!(
            plugin.published_all(screen, "frame_sequence").len(),
            settled,
            "no frame is reported once the plugin stops asking"
        );
    });
}

#[test]
fn frame_events_go_back_to_false_when_the_plugin_host_lets_go_of_the_tree() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        let (window, screen, _client) = session_with_a_window(session, &plugin);
        plugin.write(screen, &[("frame_events", TreeValue::Bool(true))]);
        wait("no frame was reported", || {
            draw_frames(&plugin, window, 2);
            plugin.published(screen, "frame_sequence")
        });
        plugin.detach();
        plugin.wait_published(screen, "frame_events", &TreeValue::Bool(false));
    });
}
