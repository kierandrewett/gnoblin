//! The plugin host controls two things the compositor does for each window: when the window's client is
//! told to draw its next frame (`frame_policy`), and what the plugin hears of the frame that showed it (`presented`).
//! Every test runs a real client over a real socket, asks for frame callbacks and presentation feedback as a toolkit
//! does, and reads what the client was answered and what the plugin was told.

use gnoblin_wayland_testkit::session;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use gnoblin_backend::headless::Headless;
use gnoblin_backend::{
    Backend, BackendError, BackendEvent, Capabilities, Host as _, InputSource, Output, Present, Presentation, Target,
};
use gnoblin_render::transaction::TreeValue;
use gnoblin_render_frame::image::Image;
use gnoblin_types::OutputId;
use gnoblin_wayland::State;
use gnoblin_wayland_testkit::session::frame::{Answers, Feedback, Presented, Told, animate, steps};
use session::plugin::Plugin;
use session::{Client, Session, Window};
use smithay::reexports::calloop::LoopHandle;
use wayland_protocols::wp::presentation_time::client::wp_presentation;

fn text(value: &str) -> TreeValue {
    TreeValue::Text(value.to_owned())
}

fn answered(answers: &Answers) -> u32 {
    answers.load(Ordering::SeqCst)
}

/// Asks for a frame callback on the window and draws it, as a toolkit does for each frame.
fn ask_and_draw(client: &mut Client, window: &Window, answers: &Answers) {
    window.surface.frame(&client.qh, Arc::clone(answers));
    client.attach_buffer(&window.surface, 200, 150);
}

/// Waits long enough for an answer the compositor means to send to have arrived, and checks that none has.
#[track_caller]
fn assert_still_unanswered(client: &mut Client, answers: &Answers, expected: u32, why: &str) {
    for _ in 0..24 {
        thread::sleep(Duration::from_millis(25));
        client.roundtrip();
        assert_eq!(answered(answers), expected, "{why}");
    }
}

#[test]
fn a_held_window_is_answered_once_the_plugin_sets_it_back_to_auto() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.example.paced", "Paced");
        let node = plugin.wait_window_node();
        let answers: Answers = Arc::default();

        ask_and_draw(&mut client, &window, &answers);
        client.wait_until("the first frame callback", |_| answered(&answers) == 1);

        plugin.write(node, &[("frame_policy", text("hold"))]);
        ask_and_draw(&mut client, &window, &answers);
        assert_still_unanswered(
            &mut client,
            &answers,
            1,
            "a held window is drawn, and its client is left waiting",
        );

        plugin.write(node, &[("frame_policy", text("auto"))]);
        client.wait_until("the held callback", |_| answered(&answers) == 2);
    });
}

#[test]
fn a_window_the_plugin_never_paced_is_answered_after_every_frame() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.example.plain", "Plain");
        let answers: Answers = Arc::default();
        for expected in 1..=3 {
            ask_and_draw(&mut client, &window, &answers);
            client.wait_until("a frame callback", |_| answered(&answers) == expected);
        }
    });
}

#[test]
fn a_throttled_window_is_answered_no_faster_than_its_rate() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.example.paced", "Paced");
        let node = plugin.wait_window_node();
        plugin.write(
            node,
            &[
                ("frame_policy", text("throttle")),
                ("frame_rate", TreeValue::Double(10.0)),
            ],
        );
        let throttled = animate(&mut client, &window, Duration::from_secs(2));
        // The steps are the compositor's own stamps: a busy machine makes a step longer and never shorter than the
        // interval, so the bounds below do not depend on how fast the test's threads run. A window answered at the
        // output's refresh instead would show steps of 17 ms.
        assert!(
            throttled.len() >= 3,
            "10 Hz over two seconds does not stall: {} answers",
            throttled.len()
        );
        let throttled_steps = steps(&throttled);
        let fastest = throttled_steps.iter().min().copied().expect("steps");
        assert!(
            fastest >= 100,
            "10 Hz is one answer in 100 ms at the most: {fastest} ms in {throttled_steps:?}"
        );
    });
}

#[test]
fn a_held_window_is_answered_again_when_the_plugin_lets_go_of_the_tree() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.socket());
        let window = client.map_window("org.example.paced", "Paced");
        let node = plugin.wait_window_node();
        let seat = plugin.wait_seat_node();
        plugin.write(
            node,
            &[
                ("frame_policy", text("hold")),
                ("report_presented", TreeValue::Bool(true)),
            ],
        );
        plugin.write(seat, &[("builtin_motion", TreeValue::Bool(false))]);
        let answers: Answers = Arc::default();
        ask_and_draw(&mut client, &window, &answers);
        assert_still_unanswered(&mut client, &answers, 0, "held while the plugin host holds the tree");

        plugin.detach();
        client.wait_until("the callback of a window nobody holds", |_| answered(&answers) == 1);
        plugin.wait_published(node, "frame_policy", &text("auto"));
        plugin.wait_published(node, "report_presented", &TreeValue::Bool(false));
        plugin.wait_published(seat, "builtin_motion", &TreeValue::Bool(true));
    });
}

#[test]
fn the_plugin_hears_the_instant_the_window_reached_the_screen_that_its_client_was_told() {
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_with_plugin(hooks);
    session.run(move |session| {
        plugin.attach();
        let seat = plugin.wait_seat_node();
        plugin.write(seat, &[("builtin_motion", TreeValue::Bool(false))]);
        let mut client = Client::connect(session.socket());
        let presentation: wp_presentation::WpPresentation = client
            .globals
            .bind(&client.qh, 1..=2, ())
            .expect("the session advertises wp_presentation");
        let window = client.map_window("org.example.timed", "Timed");
        let node = plugin.wait_window_node();
        let answers: Answers = Arc::default();
        ask_and_draw(&mut client, &window, &answers);
        client.wait_until("a frame callback", |_| answered(&answers) == 1);
        assert_eq!(
            plugin.published(node, "presented"),
            None,
            "a window the plugin did not ask about is not stamped"
        );

        plugin.write(node, &[("report_presented", TreeValue::Bool(true))]);
        let presented: Presented = Arc::default();
        let _feedback = presentation.feedback(&window.surface, &client.qh, Arc::clone(&presented));
        client.attach_buffer(&window.surface, 200, 150);
        client.wait_until("a presentation feedback", |_| {
            !presented.lock().expect("the lock is not poisoned").is_empty()
        });
        let told = presented.lock().expect("the lock is not poisoned")[0];
        assert!(told > 0, "the client was told a real time");
        let deadline = Instant::now() + session::TIMEOUT;
        loop {
            let heard = plugin.published_all(node, "presented");
            if heard.contains(&TreeValue::Uint(told)) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the plugin was never told {told}, the same reading of the same clock the client was told: {heard:?}"
            );
            thread::sleep(Duration::from_millis(10));
        }
    });
}

/// The headless backend presenting as a display that flips on its vblank, as the DRM backend does: a frame `render`
/// draws is on the screen only when the next `dispatch` reports its flip, at a time and a refresh count of the
/// display's, which this backend makes up far from the compositor's clock so a test can tell them apart.
struct Flipping {
    inner: Headless,
    queued: Vec<OutputId>,
    flips: u64,
}

/// When the first made-up flip is shown: an hour and a bit after boot, nowhere near a test's own clock reading.
const FLIP_EPOCH: Duration = Duration::from_secs(3_600 * 1_000);
/// The display's refresh count at the first made-up flip.
const FLIP_SEQUENCE: u64 = 9_000;

impl Backend<State> for Flipping {
    fn name(&self) -> &'static str {
        "flipping"
    }

    fn outputs(&self) -> &[Output] {
        Backend::<State>::outputs(&self.inner)
    }

    fn output(&self, id: OutputId) -> Option<&Output> {
        Backend::<State>::output(&self.inner, id)
    }

    fn target(&mut self, id: OutputId) -> Option<&mut dyn Target> {
        Backend::<State>::target(&mut self.inner, id)
    }

    fn input(&mut self) -> &mut dyn InputSource {
        Backend::<State>::input(&mut self.inner)
    }

    fn register(&mut self, loop_handle: &LoopHandle<'static, State>) -> std::io::Result<()> {
        self.inner.register(loop_handle)
    }

    fn render(&mut self, host: &mut State, output: OutputId) -> Result<Present, BackendError> {
        self.inner.render(host, output)?;
        self.queued.push(output);
        Ok(Present::Rendered)
    }

    fn capture(&mut self, output: OutputId, with_cursor: bool) -> Option<Image> {
        Backend::<State>::capture(&mut self.inner, output, with_cursor)
    }

    fn dispatch(&mut self, host: &mut State) -> Vec<BackendEvent> {
        let events = self.inner.dispatch(host);
        for output in self.queued.drain(..) {
            self.flips += 1;
            host.presented(
                output,
                Some(Presentation {
                    time: FLIP_EPOCH + Duration::from_millis(16 * self.flips),
                    sequence: FLIP_SEQUENCE + self.flips,
                    hardware_clock: true,
                    refresh: None,
                    vsync: true,
                }),
            );
        }
        events
    }

    fn reports_presentation(&self) -> bool {
        true
    }

    fn capabilities(&mut self) -> Capabilities {
        Backend::<State>::capabilities(&mut self.inner)
    }
}

#[test]
fn a_flipping_backend_answers_feedback_with_the_flips_time_and_sequence() {
    let session = Session::start_with_backend(Box::new(Flipping {
        inner: Headless::new(),
        queued: Vec::new(),
        flips: 0,
    }));
    session.run(move |session| {
        let mut client = Client::connect(session.socket());
        let presentation: wp_presentation::WpPresentation = client
            .globals
            .bind(&client.qh, 1..=2, ())
            .expect("the session advertises wp_presentation");
        let window = client.map_window("org.example.flipped", "Flipped");
        let told: Feedback = Arc::default();
        let _feedback = presentation.feedback(&window.surface, &client.qh, Arc::clone(&told));
        client.attach_buffer(&window.surface, 200, 150);
        client.wait_until("a presentation feedback", |_| {
            !told.lock().expect("the lock is not poisoned").is_empty()
        });
        let heard = told.lock().expect("the lock is not poisoned").clone();
        let [
            Told::Presented {
                nanos, sequence, flags, ..
            },
        ] = heard[..]
        else {
            panic!("one feedback, told presented once: {heard:?}");
        };
        let epoch = FLIP_EPOCH.as_nanos();
        assert!(
            nanos > epoch && nanos < epoch + 1_000_000_000,
            "the client is told the flip's time, not when the frame was queued: {nanos} ns"
        );
        assert!(
            sequence > FLIP_SEQUENCE && sequence < FLIP_SEQUENCE + 1_000,
            "and the display's refresh count: {sequence}"
        );
        assert_eq!(flags & 0b111, 0b111, "vsync, hw_clock and hw_completion: {flags:#b}");
    });
}
