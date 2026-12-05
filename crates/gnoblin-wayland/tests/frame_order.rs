//! What a client has been sent by the time a frame has been drawn.
//!
//! A frame is decided, then drawn, and the draw is the slow part: on the software renderer it took 8 to 11 ms of a
//! 16 ms refresh. The configure the frame's tree work queued and the frame callbacks of the frame used to leave only
//! after the draw, so a client that redraws at once (foot answers in 1 to 2 ms) committed after the next frame had
//! begun and drew at half the refresh rate: configure and frame-done reached it together every 32 ms. Both now leave
//! before the draw.
//!
//! A client that answers the configure at once is waited for, briefly, before the frame is drawn, so the frame that sent
//! the configure draws the client at its new size. A client that draws only when a frame callback tells it to (foot,
//! GTK) is sent the frame's callbacks before that wait, and a configure sent in a turn whose frame was not drawn (a
//! nested parent still busy with the last one) is waited for by the next frame that is.
//!
//! The session runs on the headless backend wrapped in [`Gated`], which holds the loop once a frame has been drawn,
//! before the loop ends its turn and flushes, until the test's client says it received what it waits for. A client
//! that has received it by then was sent it before the draw ended. [`Gated`] can also play a backend whose frame is
//! not due, which draws nothing, as the nested backend does while its parent has not finished the last frame.

use gnoblin_wayland_testkit::session;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use gnoblin_backend::headless::{Headless, HeadlessTarget};
use gnoblin_backend::{Backend, BackendError, BackendEvent, InputSource, Present, Target};
use gnoblin_render::transaction::TreeValue;
use gnoblin_render_frame::image::Image;
use gnoblin_types::OutputId;
use gnoblin_wayland::State;
use gnoblin_wayland_testkit::session::frame::Answers;
use session::plugin::Plugin;
use session::{App, Client, Session};
use smithay::reexports::calloop::LoopHandle;

/// How long the loop is held after a drawn frame before it goes on without the client's word.
const HOLD: Duration = Duration::from_secs(1);

/// The hold and what the client said.
#[derive(Default)]
struct Held {
    /// The next drawn frame holds the loop.
    armed: bool,
    /// The client received what it waits for.
    signalled: bool,
    /// Whether it had when the held frame let the loop go, once one has.
    caught: Option<bool>,
    /// The held frame, as the backend drew it.
    drawn: Option<Image>,
}

/// The hold and the client's word, shared by the session's thread and the test's.
#[derive(Default)]
struct Gate {
    held: Mutex<Held>,
    changed: Condvar,
    /// The backend's frame is not due: it draws nothing, and describes nothing.
    not_due: AtomicBool,
}

impl Gate {
    fn lock(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Holds the loop after the next frame that is drawn.
    fn arm(&self) {
        *self.lock() = Held {
            armed: true,
            ..Held::default()
        };
    }

    /// The client received what it waits for.
    fn signal(&self) {
        self.lock().signalled = true;
        self.changed.notify_all();
    }

    /// Whether the backend's frame is due: while it is not, nothing is described or drawn.
    fn set_due(&self, due: bool) {
        self.not_due.store(!due, Ordering::SeqCst);
    }

    /// Whether the client had received it when the held frame let the loop go.
    fn caught(&self) -> bool {
        let (held, _) = self
            .changed
            .wait_timeout_while(self.lock(), session::TIMEOUT, |held| held.caught.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        held.caught.expect("a drawn frame held the loop")
    }

    /// The frame that held the loop, as it was drawn, once one has.
    fn drawn(&self) -> Image {
        let (mut held, _) = self
            .changed
            .wait_timeout_while(self.lock(), session::TIMEOUT, |held| held.caught.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        held.drawn.take().expect("the held frame was captured")
    }

    /// Called once a frame has been drawn (`drawn`, its capture): holds the loop for at most [`HOLD`] for the client's
    /// word, once.
    fn hold(&self, drawn: Option<Image>) {
        let held = self.lock();
        if !held.armed {
            return;
        }
        let (mut held, _) = self
            .changed
            .wait_timeout_while(held, HOLD, |held| !held.signalled)
            .unwrap_or_else(PoisonError::into_inner);
        held.armed = false;
        held.caught = Some(held.signalled);
        held.drawn = drawn;
        self.changed.notify_all();
    }
}

/// The headless backend, holding the loop after a drawn frame when the gate is armed.
struct Gated {
    inner: Headless,
    gate: Arc<Gate>,
}

impl Gated {
    fn presents(&self, output: OutputId) -> u64 {
        self.inner.target_of(output).map_or(0, HeadlessTarget::presents)
    }
}

impl Backend<State> for Gated {
    fn name(&self) -> &'static str {
        "gated"
    }

    fn outputs(&self) -> &[gnoblin_backend::Output] {
        Backend::<State>::outputs(&self.inner)
    }

    fn output(&self, id: OutputId) -> Option<&gnoblin_backend::Output> {
        Backend::<State>::output(&self.inner, id)
    }

    fn target(&mut self, id: OutputId) -> Option<&mut dyn Target> {
        Backend::<State>::target(&mut self.inner, id)
    }

    fn input(&mut self) -> &mut dyn InputSource {
        Backend::<State>::input(&mut self.inner)
    }

    fn register(&mut self, loop_handle: &LoopHandle<'static, State>) -> std::io::Result<()> {
        Backend::<State>::register(&mut self.inner, loop_handle)
    }

    fn render(&mut self, host: &mut State, output: OutputId) -> Result<Present, BackendError> {
        // As the nested backend while its parent has not finished the last frame: the host keeps the damage.
        if self.gate.not_due.load(Ordering::SeqCst) {
            return Ok(Present::Nothing);
        }
        let before = self.presents(output);
        let rendered = Backend::<State>::render(&mut self.inner, host, output);
        if self.presents(output) > before {
            let drawn = if self.gate.lock().armed {
                Backend::<State>::capture(&mut self.inner, output, false)
            } else {
                None
            };
            self.gate.hold(drawn);
        }
        rendered
    }

    fn capture(&mut self, output: OutputId, with_cursor: bool) -> Option<Image> {
        Backend::<State>::capture(&mut self.inner, output, with_cursor)
    }

    fn footprint(&self, output: OutputId) -> gnoblin_render_frame::footprint::Footprint {
        Backend::<State>::footprint(&self.inner, output)
    }

    fn frame_due(&mut self, _output: OutputId) -> bool {
        !self.gate.not_due.load(Ordering::SeqCst)
    }

    fn dispatch(&mut self, host: &mut State) -> Vec<BackendEvent> {
        Backend::<State>::dispatch(&mut self.inner, host)
    }
}

/// Reads what the session sends until `done` holds, without a round trip: the loop may be held, and a round trip waits
/// for it.
#[track_caller]
fn receive_until(client: &mut Client, what: &str, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + session::TIMEOUT;
    loop {
        client.queue.flush().expect("the requests are sent");
        client
            .queue
            .dispatch_pending(&mut client.state)
            .expect("the events are read");
        if done(&client.state) {
            return;
        }
        assert!(Instant::now() < deadline, "the client never received {what}");
        if let Some(guard) = client.queue.prepare_read() {
            // The socket's read timeout bounds this, so a session that sends nothing fails the deadline above.
            let _ = guard.read();
        }
    }
}

/// A session on the gated backend, with motion off so a mapped window draws no frames of its own after it settles.
fn start() -> (Session, Plugin, Arc<Gate>) {
    let (plugin, hooks) = Plugin::new();
    let gate = Arc::new(Gate::default());
    let backend = Gated {
        inner: Headless::new(),
        gate: Arc::clone(&gate),
    };
    (Session::start_on_backend(Box::new(backend), hooks), plugin, gate)
}

/// Takes the tree, turns the motion off, and maps a window: the client and the window's node, settled.
fn map(session: &session::Handle, plugin: &Plugin) -> (Client, session::Window, gnoblin_types::NodeId) {
    plugin.attach();
    let seat = plugin.wait_seat_node();
    plugin.write(seat, &[("builtin_motion", TreeValue::Bool(false))]);
    let mut client = Client::connect(session.socket());
    let window = client.map_window("org.example.order", "Order");
    let node = plugin.wait_window_node();
    client.roundtrip();
    (client, window, node)
}

#[test]
fn a_configure_the_plugin_asked_for_reaches_the_client_before_the_frame_has_been_drawn() {
    let (session, plugin, gate) = start();
    session.run(move |session| {
        let (mut client, _window, node) = map(session, &plugin);

        // The window moves as well, so the frame that applies the write draws.
        gate.arm();
        plugin.write(
            node,
            &[
                ("x", TreeValue::Double(40.0)),
                ("width", TreeValue::Double(321.0)),
                ("height", TreeValue::Double(234.0)),
            ],
        );
        receive_until(&mut client, "the configure for the size the plugin wrote", |app| {
            app.configure_log
                .iter()
                .any(|configure| configure.width == 321 && configure.height == 234)
        });
        gate.signal();
        assert!(
            gate.caught(),
            "the configure reached the client before the frame that applied the write had ended"
        );
    });
}

#[test]
fn a_frame_callback_reaches_the_client_before_the_frame_that_answers_it_has_been_drawn() {
    let (session, plugin, gate) = start();
    session.run(move |session| {
        let (mut client, window, _node) = map(session, &plugin);

        gate.arm();
        let answers: Answers = Arc::default();
        window.surface.frame(&client.qh, Arc::clone(&answers));
        let buffer = client.solid_buffer(200, 150, [0, 0, 255, 255]);
        window.surface.attach(Some(&buffer), 0, 0);
        window.surface.damage(0, 0, 200, 150);
        window.surface.commit();
        receive_until(&mut client, "the frame callback", |_| {
            answers.load(Ordering::SeqCst) > 0
        });
        gate.signal();
        assert!(
            gate.caught(),
            "the frame callback reached the client before the frame that showed its commit had ended"
        );
    });
}

#[test]
fn a_client_that_commits_its_configure_at_once_is_drawn_at_the_new_size_in_the_frame_that_sent_it() {
    // The frame waits a few milliseconds for the commit, and a test client in a debug build on a busy machine answers in
    // 3-5 ms, so one resize can miss the wait by chance. Without the wait no attempt can pass: the frame is drawn as
    // soon as the configure has gone out, before any client could answer it.
    const ATTEMPTS: i32 = 8;
    let (session, plugin, gate) = start();
    session.run(move |session| {
        let (mut client, window, node) = map(session, &plugin);
        let mut caught_in_time = 0;
        for attempt in 1..=ATTEMPTS {
            // Each size is 20 px larger than the last, so its bottom right corner is covered by this commit only.
            let (width, height) = (200 + 20 * attempt, 150 + 20 * attempt);
            // The buffer is made before the write, so the client's answer is an attach and a commit.
            let red = client.solid_buffer(width, height, [0, 0, 255, 255]);
            client.roundtrip();

            gate.arm();
            plugin.write(
                node,
                &[
                    ("x", TreeValue::Double(40.0)),
                    ("y", TreeValue::Double(30.0 + f64::from(attempt))),
                    ("width", TreeValue::Double(f64::from(width))),
                    ("height", TreeValue::Double(f64::from(height))),
                ],
            );
            receive_until(&mut client, "the configure for the size the plugin wrote", |app| {
                app.configure_log
                    .iter()
                    .any(|configure| configure.width == width && configure.height == height)
            });
            window.xdg_surface.set_window_geometry(0, 0, width, height);
            window.surface.attach(Some(&red), 0, 0);
            window.surface.damage(0, 0, width, height);
            window.surface.commit();
            client.queue.flush().expect("the commit is sent");
            gate.signal();
            assert!(gate.caught(), "the frame that applied the write held the loop");
            let corner = gnoblin_types::Point::new(40 + width - 3, 30 + attempt + height - 3);
            if gate.drawn().pixel(corner) == Some([255, 0, 0, 255]) {
                caught_in_time += 1;
            }
            client.roundtrip();
        }
        assert!(
            caught_in_time > 0,
            "no frame that sent a configure drew the client's answer to it, in {ATTEMPTS} resizes"
        );
    });
}

#[test]
fn a_client_that_draws_on_its_frame_callback_is_drawn_at_the_new_size_in_the_next_frame_that_is_drawn() {
    // foot and GTK draw for a configure only once a frame callback tells them to, and on a nested session the configure
    // mostly goes out in a turn whose frame is not drawn. The next frame that is drawn waited for nothing (the configure
    // was forgotten) and answered the callbacks only when it was described, after any wait, so the client's commit
    // always reached the frame after it: foot's edge trailed the pointer by a frame more than a client that answers
    // the configure at once. As in the test above, a debug test client can miss the wait by chance, hence the attempts.
    const ATTEMPTS: i32 = 8;
    let (session, plugin, gate) = start();
    session.run(move |session| {
        let (mut client, window, node) = map(session, &plugin);
        let mut caught_in_time = 0;
        for attempt in 1..=ATTEMPTS {
            let (width, height) = (200 + 20 * attempt, 150 + 20 * attempt);
            let red = client.solid_buffer(width, height, [0, 0, 255, 255]);
            client.roundtrip();

            // The client asks for its next frame callback with a commit that changes nothing, as it does with each
            // frame it draws. No frame is drawn while the backend's frame is not due, so the callback is not answered.
            gate.set_due(false);
            let answers: Answers = Arc::default();
            window.surface.frame(&client.qh, Arc::clone(&answers));
            window.surface.commit();
            client.roundtrip();
            plugin.write(
                node,
                &[
                    ("x", TreeValue::Double(40.0)),
                    ("y", TreeValue::Double(30.0 + f64::from(attempt))),
                    ("width", TreeValue::Double(f64::from(width))),
                    ("height", TreeValue::Double(f64::from(height))),
                ],
            );
            receive_until(&mut client, "the configure for the size the plugin wrote", |app| {
                app.configure_log
                    .iter()
                    .any(|configure| configure.width == width && configure.height == height)
            });
            client.roundtrip();
            assert_eq!(
                answers.load(Ordering::SeqCst),
                0,
                "a frame callback was answered while no frame was drawn"
            );

            // The frame is due again. The geometry the client will commit is a request that wakes the loop.
            gate.arm();
            gate.set_due(true);
            window.xdg_surface.set_window_geometry(0, 0, width, height);
            receive_until(&mut client, "the frame callback", |_| {
                answers.load(Ordering::SeqCst) > 0
            });
            window.surface.attach(Some(&red), 0, 0);
            window.surface.damage(0, 0, width, height);
            window.surface.commit();
            client.queue.flush().expect("the commit is sent");
            gate.signal();
            assert!(gate.caught(), "the frame after the write held the loop");
            let corner = gnoblin_types::Point::new(40 + width - 3, 30 + attempt + height - 3);
            if gate.drawn().pixel(corner) == Some([255, 0, 0, 255]) {
                caught_in_time += 1;
            }
            client.roundtrip();
        }
        assert!(
            caught_in_time > 0,
            "no drawn frame drew the answer of a client that draws on its frame callback, in {ATTEMPTS} resizes"
        );
    });
}

#[test]
fn a_plugin_write_that_follows_the_clients_commit_of_a_size_it_wrote_is_drawn_in_the_same_frame() {
    // std's toolkit answers a resize with the size first and, in its next transaction 2-6 ms later, the frame laid out
    // round the window for that size. A frame drawn as soon as the client committed the size showed the client at the
    // new size with the plugin's layout for the old one. Here the second transaction moves the window: a frame that
    // waited for it draws the client's new size at the new place. As in the tests above, a debug build on a busy
    // machine can miss the wait by chance, hence the attempts; without the wait no attempt can pass, because the second
    // write is only sent once the client has committed.
    const ATTEMPTS: i32 = 8;
    const MOVED_X: i32 = 60;
    let (session, plugin, gate) = start();
    session.run(move |session| {
        let (mut client, window, node) = map(session, &plugin);
        let mut caught_in_time = 0;
        for attempt in 1..=ATTEMPTS {
            let (width, height) = (200 + 20 * attempt, 150 + 20 * attempt);
            let y = 30 + attempt;
            let red = client.solid_buffer(width, height, [0, 0, 255, 255]);
            client.roundtrip();

            gate.arm();
            plugin.write(
                node,
                &[
                    ("x", TreeValue::Double(40.0)),
                    ("y", TreeValue::Double(f64::from(y))),
                    ("width", TreeValue::Double(f64::from(width))),
                    ("height", TreeValue::Double(f64::from(height))),
                ],
            );
            receive_until(&mut client, "the configure for the size the plugin wrote", |app| {
                app.configure_log
                    .iter()
                    .any(|configure| configure.width == width && configure.height == height)
            });
            window.xdg_surface.set_window_geometry(0, 0, width, height);
            window.surface.attach(Some(&red), 0, 0);
            window.surface.damage(0, 0, width, height);
            window.surface.commit();
            client.queue.flush().expect("the commit is sent");
            // The plugin's next transaction, sent once the client has committed. `write` waits for the transaction to
            // apply, and the gate holds the loop after the frame is drawn, so it is written from another thread.
            let follow = {
                let plugin = plugin.clone();
                std::thread::spawn(move || plugin.write(node, &[("x", TreeValue::Double(f64::from(MOVED_X)))]))
            };
            gate.signal();
            assert!(gate.caught(), "the frame that applied the write held the loop");
            let corner = gnoblin_types::Point::new(MOVED_X + width - 3, y + height - 3);
            if gate.drawn().pixel(corner) == Some([255, 0, 0, 255]) {
                caught_in_time += 1;
            }
            follow.join().expect("the second write applied");
            client.roundtrip();
        }
        assert!(
            caught_in_time > 0,
            "no frame that drew the client's commit of a size the plugin wrote drew the plugin's next transaction, in \
             {ATTEMPTS} resizes"
        );
    });
}
