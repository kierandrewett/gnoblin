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
//! nested parent still busy with the last one) is waited for by the next frame that is. A client that missed the wait
//! at the start of a drag is waited for again later in it, as is a plugin that missed the wait for the frame it lays out
//! round a window for a size, and a drag the plugin runs for a client's own `move` request
//! has its answer to the pointer drawn in the frame that told it of the motion, as a drag of the plugin's own does. A
//! motion the commit wait takes from a client (a virtual pointer) reaches the plugin with the seat's pointer moved there.
//! A frame that answered its callbacks before its commit wait answers again, when it is described, the callbacks that
//! came after them: the one a client commits with the buffer the wait takes, and a new window's whose hold the frame's
//! wait for frame parts ends. It draws the subsurface commits the wait takes, so it answers no callback of a commit it
//! did not draw. A size the plugin writes in the transaction that wait applies reaches the client in the same frame,
//! before the client's commit of the size before it can put that size back on the node.
//!
//! The session runs on the headless backend wrapped in [`Gated`], which holds the loop once a frame has been drawn,
//! before the loop ends its turn and flushes, until the test's client says it received what it waits for. A client
//! that has received it by then was sent it before the draw ended. [`Gated`] can also play a backend whose frame is
//! not due, which draws nothing, as the nested backend does while its parent has not finished the last frame, and stop
//! a turn before its frame is decided, so what a client sends meanwhile is read by that frame's commit wait.

use gnoblin_wayland_testkit::session;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use gnoblin_backend::headless::{Headless, HeadlessTarget};
use gnoblin_backend::{Backend, BackendError, BackendEvent, InputEvent, InputSource, Present, Target};
use gnoblin_render::transaction::{Code, TreeChange, TreeOp, TreeTransaction, TreeValue};
use gnoblin_render_frame::image::Image;
use gnoblin_types::{DeviceId, NodeId, OutputId, Point};
use gnoblin_wayland::{State, TreeBatch, TreeFrameInput, TreeHooks, TreeInput, TreeQueue};
use gnoblin_wayland_testkit::session::frame::Answers;
use session::plugin::Plugin;
use session::{App, BTN_LEFT, Client, Session};
use smithay::reexports::calloop::LoopHandle;
use wayland_client::protocol::wl_subcompositor::WlSubcompositor;
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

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
    /// The loop is held now.
    holding: bool,
}

/// A turn stopped before its frame is decided.
#[derive(Default)]
struct Stop {
    /// The next turn stops when it asks the backend whether its frame is due.
    armed: bool,
    /// A turn has stopped there.
    stopped: bool,
}

/// The hold and the client's word, shared by the session's thread and the test's.
#[derive(Default)]
struct Gate {
    held: Mutex<Held>,
    changed: Condvar,
    /// The backend's frame is not due: it draws nothing, and describes nothing.
    not_due: AtomicBool,
    /// A turn stopped before its frame is decided, and the test's word that it may go on.
    stop: Mutex<Stop>,
    stop_changed: Condvar,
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

    /// Waits until a drawn frame holds the loop: every wait of that frame is over.
    #[track_caller]
    fn wait_holding(&self) {
        let (held, _) = self
            .changed
            .wait_timeout_while(self.lock(), session::TIMEOUT, |held| !held.holding)
            .unwrap_or_else(PoisonError::into_inner);
        assert!(held.holding, "no drawn frame held the loop");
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
        let mut held = self.lock();
        if !held.armed {
            return;
        }
        held.holding = true;
        self.changed.notify_all();
        let (mut held, _) = self
            .changed
            .wait_timeout_while(held, HOLD, |held| !held.signalled)
            .unwrap_or_else(PoisonError::into_inner);
        held.armed = false;
        held.holding = false;
        held.caught = Some(held.signalled);
        held.drawn = drawn;
        self.changed.notify_all();
    }

    fn stop_lock(&self) -> MutexGuard<'_, Stop> {
        self.stop.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stops the next turn when it asks whether its frame is due: after the loop has read the clients' requests, before
    /// the frame waits for any. What a client sends while the turn is stopped is read by that frame's commit wait.
    fn stop_next_turn(&self) {
        *self.stop_lock() = Stop {
            armed: true,
            stopped: false,
        };
    }

    /// Waits until a turn has stopped.
    #[track_caller]
    fn wait_stopped(&self) {
        let (stop, _) = self
            .stop_changed
            .wait_timeout_while(self.stop_lock(), session::TIMEOUT, |stop| !stop.stopped)
            .unwrap_or_else(PoisonError::into_inner);
        assert!(stop.stopped, "no turn stopped before its frame was decided");
    }

    /// Lets the stopped turn go on.
    fn go_on(&self) {
        self.stop_lock().armed = false;
        self.stop_changed.notify_all();
    }

    /// Called as a turn asks whether its frame is due: while a stop is armed the turn stops here, for at most the
    /// session's timeout, until the test lets it go on.
    fn stop_here(&self) {
        let mut stop = self.stop_lock();
        if !stop.armed {
            return;
        }
        stop.stopped = true;
        self.stop_changed.notify_all();
        let _ = self
            .stop_changed
            .wait_timeout_while(stop, session::TIMEOUT, |stop| stop.armed)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

/// The headless backend, holding the loop after a drawn frame when the gate is armed, and stopping a turn before its
/// frame is decided when the gate says so.
struct Gated {
    inner: Headless,
    gate: Arc<Gate>,
    /// Whether the turn's frame is due, as `frame_due` answered at the start of the turn. The test may make the frame due
    /// while a turn that found it not due is running; that turn still draws nothing, as a nested backend's would, rather
    /// than drawing a frame the host decided, without waiting for anything, was not one.
    due: bool,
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
        if !self.due {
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
        // The frame path asks this before it begins the frame, once per turn.
        self.gate.stop_here();
        self.due = !self.gate.not_due.load(Ordering::SeqCst);
        self.due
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
    start_with(plugin, hooks)
}

/// [`start`] with the plugin's hooks as the test made them.
fn start_with(plugin: Plugin, hooks: TreeHooks) -> (Session, Plugin, Arc<Gate>) {
    let gate = Arc::new(Gate::default());
    let backend = Gated {
        inner: Headless::new(),
        gate: Arc::clone(&gate),
        due: true,
    };
    (Session::start_on_backend(Box::new(backend), hooks), plugin, gate)
}

/// Takes the tree, turns the motion off, and maps a window: the client and the window's node, settled. Settled means the
/// frame that first shows the window has been drawn and its turn of the loop is over, so no frame is left for the loop
/// to draw before the one a test is about.
fn map(session: &session::Handle, plugin: &Plugin) -> (Client, session::Window, gnoblin_types::NodeId) {
    plugin.attach();
    let seat = plugin.wait_seat_node();
    plugin.write(seat, &[("builtin_motion", TreeValue::Bool(false))]);
    let mut client = Client::connect(session.socket());
    let window = client.create_window("org.example.order", "Order");
    // The window is held out of the picture until the plugin has placed it, which the stand-in does in a thread of its
    // own once it has heard of the window. The frame that lets the window go and draws it can therefore still be
    // ahead of the loop when the window's node and the client's round trips have been seen. A gate armed then is spent
    // on that frame, which holds the loop before it has applied the write the test is about, and the test waits for
    // that write while the loop waits for the test: the hold ends unsignalled. A held window is answered no frame
    // callback, so the callback asked for with its first buffer is answered by the frame that lets it go. The loop
    // reads a round trip after that in a later turn than the frame's, so the frame has been drawn when it returns.
    let shown: Answers = Arc::default();
    window.surface.frame(&client.qh, Arc::clone(&shown));
    client.attach_buffer(&window.surface, 200, 150);
    let node = plugin.wait_window_node();
    receive_until(&mut client, "the frame callback of the window's first frame", |_| {
        shown.load(Ordering::SeqCst) > 0
    });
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

#[test]
fn a_focus_the_plugin_writes_in_the_transaction_a_frame_waits_for_after_a_resize_moves_the_keyboard() {
    // The frame that sent a size the plugin wrote waits for the plugin's next transaction and applies it before it draws.
    // The next frame publishes the compositor's own focus before its drain, so a seat focus that transaction wrote was
    // overwritten before anything moved the keyboard: a new window std focused in that transaction never got the keys.
    // Here the plugin's next transaction gives the keyboard to a second window; it must reach that window whether or not
    // the frame caught the transaction in time.
    const ATTEMPTS: i32 = 8;
    let (session, plugin, gate) = start();
    session.run(move |session| {
        let (mut client, window, node) = map(session, &plugin);
        let mut other = Client::connect(session.socket());
        let _other_window = other.map_window("org.example.other", "Other");
        let other_node = plugin.wait_window_nodes(2)[1];
        other.roundtrip();
        let seat = plugin.wait_seat_node();
        // Each attempt starts with the other window holding the keyboard, so giving it to the first one is a change.
        plugin.write(seat, &[("focus", TreeValue::Node(Some(other_node)))]);
        other.roundtrip();
        client.roundtrip();
        for attempt in 1..=ATTEMPTS {
            let entered = client.state.keyboard_enters;
            plugin.write(seat, &[("focus", TreeValue::Node(Some(node)))]);
            receive_until(&mut client, "the keyboard the plugin gave it", |app| {
                app.keyboard_enters > entered
            });
            other.roundtrip();
            let other_entered = other.state.keyboard_enters;

            let (width, height) = (200 + 20 * attempt, 150 + 20 * attempt);
            let red = client.solid_buffer(width, height, [0, 0, 255, 255]);
            client.roundtrip();
            gate.arm();
            plugin.write(
                node,
                &[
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
            // As above: `write` waits for the transaction to apply, and the gate holds the loop, so another thread sends it.
            let follow = {
                let plugin = plugin.clone();
                std::thread::spawn(move || plugin.write(seat, &[("focus", TreeValue::Node(Some(other_node)))]))
            };
            gate.signal();
            assert!(gate.caught(), "the frame that applied the write held the loop");
            follow.join().expect("the focus write applied");
            receive_until(&mut other, "the keyboard the plugin's transaction gave it", |app| {
                app.keyboard_enters > other_entered
            });
            client.roundtrip();
        }
    });
}

/// Moves the pointer to a global position, as a device would.
fn motion(session: &session::Handle, at: Point) {
    let output = session.windows().outputs().first().copied().expect("an output");
    session.control.inject_input(InputEvent::PointerMotion {
        device: DeviceId::VIRTUAL,
        output,
        position: at,
    });
}

/// Presses or releases the left button where the pointer is.
fn button(session: &session::Handle, pressed: bool) {
    session.control.inject_input(InputEvent::PointerButton {
        device: DeviceId::VIRTUAL,
        button: BTN_LEFT,
        pressed,
    });
}

/// Puts the window's node at `(x, y)` with the size `(width, height)` and has the client show a red buffer of that size.
fn show_red(client: &mut Client, window: &session::Window, plugin: &Plugin, node: NodeId, rect: (i32, i32, i32, i32)) {
    let (x, y, width, height) = rect;
    plugin.write(
        node,
        &[
            ("x", TreeValue::Double(f64::from(x))),
            ("y", TreeValue::Double(f64::from(y))),
            ("width", TreeValue::Double(f64::from(width))),
            ("height", TreeValue::Double(f64::from(height))),
        ],
    );
    let red = client.solid_buffer(width, height, [0, 0, 255, 255]);
    window.xdg_surface.set_window_geometry(0, 0, width, height);
    window.surface.attach(Some(&red), 0, 0);
    window.surface.damage(0, 0, width, height);
    window.surface.commit();
    client.roundtrip();
}

#[test]
fn a_client_that_missed_the_commit_wait_at_the_start_of_a_drag_is_waited_for_again_later_in_the_drag() {
    // GTK draws the first sizes of a drag late and then answers each configure in 1-2 ms. After two misses no frame of
    // the drag waited for it again, so it was drawn a frame late for the rest of the drag (2.3 frames behind the pointer
    // where foot was 1.4). Here a plugin node's press holds the drag, the client lets the first two sizes go by, then
    // answers every size at once: a later frame of the same drag draws its answer.
    const HANDLE: NodeId = NodeId::new(0x7201);
    const STEPS: i32 = 14;
    let (session, plugin, gate) = start();
    session.run(move |session| {
        let (mut client, window, node) = map(session, &plugin);
        show_red(&mut client, &window, &plugin, node, (40, 30, 200, 150));
        // A plugin node away from the window; a press on it holds the pointer for the plugin's drag.
        plugin.create(
            "view",
            HANDLE,
            None,
            &[
                ("x", TreeValue::Double(900.0)),
                ("y", TreeValue::Double(600.0)),
                ("width", TreeValue::Double(40.0)),
                ("height", TreeValue::Double(40.0)),
            ],
        );
        motion(session, Point::new(920, 620));
        client.roundtrip();
        button(session, true);
        plugin.wait_input(HANDLE, "press", 1);
        client.roundtrip();

        let mut caught_in_time = 0;
        for step in 1..=STEPS {
            let (width, height) = (200 + 20 * step, 150 + 20 * step);
            let answers = step > 2;
            let red = client.solid_buffer(width, height, [0, 0, 255, 255]);
            client.roundtrip();
            gate.arm();
            plugin.write(
                node,
                &[
                    ("width", TreeValue::Double(f64::from(width))),
                    ("height", TreeValue::Double(f64::from(height))),
                ],
            );
            receive_until(&mut client, "the configure for the size the plugin wrote", |app| {
                app.configure_log
                    .iter()
                    .any(|configure| configure.width == width && configure.height == height)
            });
            if answers {
                window.xdg_surface.set_window_geometry(0, 0, width, height);
                window.surface.attach(Some(&red), 0, 0);
                window.surface.damage(0, 0, width, height);
                window.surface.commit();
                client.queue.flush().expect("the commit is sent");
            }
            gate.signal();
            assert!(gate.caught(), "the frame that applied the write held the loop");
            let corner = Point::new(40 + width - 3, 30 + height - 3);
            if answers && gate.drawn().pixel(corner) == Some([255, 0, 0, 255]) {
                caught_in_time += 1;
            }
            client.roundtrip();
        }
        button(session, false);
        client.roundtrip();
        assert!(
            caught_in_time > 0,
            "after missing the first two sizes of a drag, no frame of it drew the client's answer to a size, in {} \
             resizes it answered at once",
            STEPS - 2
        );
    });
}

#[test]
fn a_plugin_that_missed_the_wait_for_frame_parts_at_the_start_of_a_drag_is_waited_for_again_later_in_the_drag() {
    // std sends nothing after some sizes of a drag, and two misses in a row of the wait for the frame it lays out round
    // the window ended that wait for the rest of the drag: a foot resize then drew the titlebar a size behind the
    // content in 40 of 89 frames. Here a plugin node's press holds the drag, the client commits each size at once, and
    // the plugin's next transaction (a move, standing for the frame laid out for the size) comes too late for the first
    // two sizes and at once after that: a later frame of the same drag draws it with the client's commit.
    const HANDLE: NodeId = NodeId::new(0x7204);
    const STEPS: i32 = 14;
    const MOVED_X: i32 = 60;
    let (session, plugin, gate) = start();
    session.run(move |session| {
        let (mut client, window, node) = map(session, &plugin);
        show_red(&mut client, &window, &plugin, node, (40, 30, 200, 150));
        plugin.create(
            "view",
            HANDLE,
            None,
            &[
                ("x", TreeValue::Double(900.0)),
                ("y", TreeValue::Double(600.0)),
                ("width", TreeValue::Double(40.0)),
                ("height", TreeValue::Double(40.0)),
            ],
        );
        motion(session, Point::new(920, 620));
        client.roundtrip();
        button(session, true);
        plugin.wait_input(HANDLE, "press", 1);
        client.roundtrip();

        let mut caught_in_time = 0;
        for step in 1..=STEPS {
            let (width, height) = (200 + 20 * step, 150 + 20 * step);
            let late = step <= 2;
            let red = client.solid_buffer(width, height, [0, 0, 255, 255]);
            client.roundtrip();
            gate.arm();
            plugin.write(
                node,
                &[
                    ("x", TreeValue::Double(40.0)),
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
            let follow = {
                let plugin = plugin.clone();
                std::thread::spawn(move || {
                    if late {
                        std::thread::sleep(Duration::from_millis(30));
                    }
                    plugin.write(node, &[("x", TreeValue::Double(f64::from(MOVED_X)))]);
                })
            };
            gate.signal();
            assert!(gate.caught(), "the frame that applied the write held the loop");
            let corner = Point::new(MOVED_X + width - 3, 30 + height - 3);
            if !late && gate.drawn().pixel(corner) == Some([255, 0, 0, 255]) {
                caught_in_time += 1;
            }
            follow.join().expect("the plugin's next transaction applied");
            client.roundtrip();
        }
        button(session, false);
        client.roundtrip();
        assert!(
            caught_in_time > 0,
            "after the plugin missed the wait for frame parts on the first two sizes of a drag, no frame of it drew its \
             next transaction with the client's commit, in {} sizes it answered at once",
            STEPS - 2
        );
    });
}

#[test]
fn a_plugin_answer_to_the_pointer_in_a_move_the_client_asked_for_is_drawn_in_the_frame_that_told_it_of_the_motion() {
    // A client with its own titlebar (GTK) asks for `move` with its press, and the plugin drags the window after the
    // seat's pointer. The frames did not take that for a drag, so none waited for the plugin's answer to the motion it
    // published: the window trailed the pointer by a frame more (2.4 frames) than in a move of the plugin's own (1.3).
    // As in the tests above, a debug build can miss the wait by chance, hence the attempts.
    const ATTEMPTS: i32 = 8;
    let published: Arc<(Mutex<u64>, Condvar)> = Arc::default();
    let (plugin, mut hooks) = Plugin::new();
    let publish = Arc::clone(&hooks.publish);
    hooks.publish = {
        let published = Arc::clone(&published);
        Arc::new(move |batch: TreeBatch| {
            let moved = batch
                .changes
                .iter()
                .any(|change| matches!(change, TreeChange::Set { key, .. } if key == "pointer_x"));
            publish(batch);
            if moved {
                *published.0.lock().unwrap_or_else(PoisonError::into_inner) += 1;
                published.1.notify_all();
            }
        })
    };
    let (session, plugin, gate) = start_with(plugin, hooks);
    session.run(move |session| {
        let (mut client, window, node) = map(session, &plugin);
        let (_keyboard, pointer) = client.seat_devices();
        assert!(pointer.is_some(), "the seat offers a pointer");
        let (width, height) = (200, 150);
        let mut x = 40;
        show_red(&mut client, &window, &plugin, node, (x, 30, width, height));
        let mut caught_in_time = 0;
        for attempt in 1..=ATTEMPTS {
            motion(session, Point::new(x + 100, 100));
            client.roundtrip();
            let buttons = client.state.pointer_buttons.len();
            button(session, true);
            client.wait_until("the press on the window", |app| app.pointer_buttons.len() > buttons);
            let serial = client.state.button_serial.expect("the press carried a serial");
            window.toplevel._move(&client.seat, serial);
            client.roundtrip();
            plugin.wait_request(node, "move", usize::try_from(attempt).expect("a small count"));

            // The plugin answers the motion as soon as it is published, as std's toolkit does.
            let to = x + 30;
            let seen = *published.0.lock().unwrap_or_else(PoisonError::into_inner);
            let answer = {
                let plugin = plugin.clone();
                let published = Arc::clone(&published);
                std::thread::spawn(move || {
                    let (count, _) = published
                        .1
                        .wait_timeout_while(
                            published.0.lock().unwrap_or_else(PoisonError::into_inner),
                            session::TIMEOUT,
                            |count| *count == seen,
                        )
                        .unwrap_or_else(PoisonError::into_inner);
                    assert!(*count > seen, "the motion was published");
                    drop(count);
                    plugin.write(node, &[("x", TreeValue::Double(f64::from(to)))]);
                })
            };
            gate.arm();
            motion(session, Point::new(to + 100, 100));
            gate.signal();
            assert!(gate.caught(), "the frame that published the motion held the loop");
            if gate.drawn().pixel(Point::new(to + width - 3, 100)) == Some([255, 0, 0, 255]) {
                caught_in_time += 1;
            }
            answer.join().expect("the plugin answered the motion");
            button(session, false);
            client.roundtrip();
            x = to;
        }
        assert!(
            caught_in_time > 0,
            "no frame that told the plugin of the pointer in a client's move drew its answer, in {ATTEMPTS} moves"
        );
    });
}

/// A virtual pointer made by a client on the session socket: its motion is a client request, so a frame's commit
/// wait, which dispatches the clients, takes it.
struct Injector {
    client: Client,
    pointer: ZwlrVirtualPointerV1,
    /// The output extents the absolute motion is stated against.
    extent: (u32, u32),
}

impl Injector {
    fn connect(session: &session::Handle) -> Self {
        let client = Client::connect(session.socket());
        let manager: ZwlrVirtualPointerManagerV1 = client
            .globals
            .bind(&client.qh, 1..=2, ())
            .expect("a client on the session socket sees the virtual pointer manager");
        let pointer = manager.create_virtual_pointer(Some(&client.seat), &client.qh, ());
        let (width, height) = session.screen();
        Self {
            client,
            pointer,
            // The last pixel of an output is `width - 1`, so the fraction `x / (width - 1)` lands on `x` exactly.
            extent: (width as u32 - 1, height as u32 - 1),
        }
    }

    /// Sends a motion to a logical position on the output, without waiting for the session to take it.
    fn send_motion(&mut self, x: u32, y: u32) {
        self.pointer.motion_absolute(0, x, y, self.extent.0, self.extent.1);
        self.pointer.frame();
        self.client.queue.flush().expect("the motion is sent");
    }
}

#[test]
fn a_motion_a_frame_takes_while_it_waits_for_a_commit_reaches_the_plugin_after_the_seats_pointer_has_moved_there() {
    // The commit wait dispatches the clients, a virtual pointer among them, and the wait for the plugin's frame parts
    // after it applies and publishes the plugin's next transaction. The pointer edges the commit wait queued went out
    // in that batch, but the seat's `pointer_x` they came with stayed with the composer until the next frame: std's
    // resize handle, which measures its drag by the seat's pointer, read the place before each motion and lost the last
    // step of a drag (a 100-pixel edge drag widened the window by 90). A motion must land within the commit wait to
    // show it, hence the attempts; the order holds in every batch.
    const HANDLE: NodeId = NodeId::new(0x7203);
    const HANDLE_AT: (u32, u32) = (600, 400);
    const ATTEMPTS: u32 = 8;
    // Per published batch: the seat's last `pointer_x` in it and the last motion the handle heard in it, in its own
    // coordinates.
    type Heard = Vec<(Option<f64>, Option<f64>)>;
    let heard: Arc<Mutex<Heard>> = Arc::default();
    let (plugin, mut hooks) = Plugin::new();
    let publish = Arc::clone(&hooks.publish);
    hooks.publish = {
        let heard = Arc::clone(&heard);
        Arc::new(move |batch: TreeBatch| {
            let pointer = batch.changes.iter().rev().find_map(|change| match change {
                TreeChange::Set {
                    key,
                    value: TreeValue::Double(x),
                    ..
                } if key == "pointer_x" => Some(*x),
                _ => None,
            });
            let motion = batch.events.iter().rev().find_map(|event| match event.event {
                TreeFrameInput::Input(TreeInput::Motion { x, .. }) if event.node == HANDLE => Some(x),
                _ => None,
            });
            heard
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((pointer, motion));
            publish(batch);
        })
    };
    let (session, plugin, _gate) = start_with(plugin, hooks);
    session.run(move |session| {
        let (mut client, window, node) = map(session, &plugin);
        show_red(&mut client, &window, &plugin, node, (40, 30, 200, 150));
        // A plugin node away from the window, which hears the pointer move over it.
        plugin.create(
            "view",
            HANDLE,
            None,
            &[
                ("x", TreeValue::Double(f64::from(HANDLE_AT.0))),
                ("y", TreeValue::Double(f64::from(HANDLE_AT.1))),
                ("width", TreeValue::Double(200.0)),
                ("height", TreeValue::Double(200.0)),
            ],
        );
        let mut injector = Injector::connect(session);
        injector.send_motion(HANDLE_AT.0 + 5, HANDLE_AT.1 + 5);
        injector.client.roundtrip();
        plugin.wait_input(HANDLE, "enter", 1);

        for attempt in 1..=ATTEMPTS {
            // The window's client acknowledges each size and never commits it, so the frame that sends the configure
            // waits the whole commit wait for it, dispatching the clients.
            let size = 200 + 10 * attempt;
            plugin.write(
                node,
                &[
                    ("width", TreeValue::Double(f64::from(size))),
                    ("height", TreeValue::Double(f64::from(size))),
                ],
            );
            // `write` returns with the drain that applied the size, before that wait: the motion lands in it.
            injector.send_motion(HANDLE_AT.0 + 5 + 10 * attempt, HANDLE_AT.1 + 5);
            // The plugin's next transaction, which the wait for frame parts applies and publishes in the same frame.
            let follow = {
                let plugin = plugin.clone();
                std::thread::spawn(move || {
                    plugin.write(HANDLE, &[("width", TreeValue::Double(f64::from(200 + attempt)))])
                })
            };
            follow.join().expect("the plugin's next transaction applied");
            injector.client.roundtrip();
            client.roundtrip();
        }
        plugin.wait_input(HANDLE, "motion", usize::try_from(ATTEMPTS).expect("a small count"));

        let heard = heard.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let mut pointer = None;
        for (batch, (moved, motion)) in heard.iter().enumerate() {
            pointer = moved.or(pointer);
            if let Some(local) = motion {
                let at = f64::from(HANDLE_AT.0) + local;
                assert_eq!(
                    pointer,
                    Some(at),
                    "batch {batch} told the plugin of a motion to x={at} while the seat's pointer was at {pointer:?} \
                     (per batch, the seat's pointer_x and the handle's last motion: {heard:?})"
                );
            }
        }
    });
}

#[test]
fn a_frame_callback_the_commit_wait_takes_is_answered_by_the_frame_that_draws_its_commit() {
    // A client that answers a configure at once commits its new buffer with the callback for its next frame, and the
    // frame's commit wait takes that commit. The frame answered its callbacks before the wait and none after it, so the
    // callback of the commit it drew was answered by no frame: on a still screen the client waited for ever. Here the
    // configure goes out in a turn whose frame is not due, and the next turn is stopped before its frame is decided
    // while the client sends its commit, so the commit wait of that turn's frame is what takes it, every time.
    let (session, plugin, gate) = start();
    session.run(move |session| {
        let (mut client, window, node) = map(session, &plugin);
        let (width, height) = (260, 190);
        let red = client.solid_buffer(width, height, [0, 0, 255, 255]);
        client.roundtrip();

        // A turn that read its frame as due before the switch may still be running; the round trip is read by a turn
        // after it, so the turn that applies the write below finds its frame not due.
        gate.set_due(false);
        client.roundtrip();
        plugin.write(
            node,
            &[
                ("width", TreeValue::Double(f64::from(width))),
                ("height", TreeValue::Double(f64::from(height))),
            ],
        );
        // The client acknowledges the configure as it reads it.
        receive_until(&mut client, "the configure for the size the plugin wrote", |app| {
            app.configure_log
                .iter()
                .any(|configure| configure.width == width && configure.height == height)
        });
        client.queue.flush().expect("the acknowledgement is sent");

        // The frame is due again, and the geometry the client will commit is a request that wakes the loop.
        gate.stop_next_turn();
        gate.set_due(true);
        window.xdg_surface.set_window_geometry(0, 0, width, height);
        client.queue.flush().expect("the geometry is sent");
        gate.wait_stopped();
        let answers: Answers = Arc::default();
        window.surface.frame(&client.qh, Arc::clone(&answers));
        window.surface.attach(Some(&red), 0, 0);
        window.surface.damage(0, 0, width, height);
        window.surface.commit();
        client.queue.flush().expect("the commit is sent");
        gate.go_on();

        // Nothing else changes, so no later frame is drawn to answer it.
        receive_until(&mut client, "the frame callback of the commit the frame drew", |_| {
            answers.load(Ordering::SeqCst) > 0
        });
    });
}

#[test]
fn a_subsurface_commit_the_commit_wait_takes_is_drawn_by_the_frame_that_answers_its_frame_callback() {
    // The commit wait also takes the commits of a client's subsurfaces, which reach the picture only when the window's
    // surface tree is built again. The frame that draws such a commit answers the callback asked for with it, and a
    // frame that does not draw it must not: a client that paces its subsurface by the callbacks (a video) would be told
    // a frame is on the screen that is not. As in the test above, the turn is stopped while the client sends its
    // commits, so the commit wait takes them, and the frame that draws them holds the loop until the client has the
    // callback.
    const AT: (i32, i32) = (40, 30);
    const SUB_AT: (i32, i32) = (20, 20);
    let (session, plugin, gate) = start();
    session.run(move |session| {
        let (mut client, window, node) = map(session, &plugin);
        let subcompositor: WlSubcompositor = client
            .globals
            .bind(&client.qh, 1..=1, ())
            .expect("the session advertises wl_subcompositor");
        let sub = client.compositor.create_surface(&client.qh, ());
        let subsurface = subcompositor.get_subsurface(&sub, &window.surface, &client.qh, ());
        subsurface.set_position(SUB_AT.0, SUB_AT.1);
        subsurface.set_desync();
        let blue = client.solid_buffer(40, 40, [255, 0, 0, 255]);
        sub.attach(Some(&blue), 0, 0);
        sub.damage(0, 0, 40, 40);
        sub.commit();
        // The parent's commit applies the subsurface's place.
        let shown: Answers = Arc::default();
        window.surface.frame(&client.qh, Arc::clone(&shown));
        window.surface.commit();
        receive_until(&mut client, "the frame that shows the subsurface", |_| {
            shown.load(Ordering::SeqCst) > 0
        });
        let (width, height) = (260, 190);
        let green = client.solid_buffer(width, height, [0, 255, 0, 255]);
        let red = client.solid_buffer(40, 40, [0, 0, 255, 255]);
        client.roundtrip();

        gate.set_due(false);
        client.roundtrip();
        plugin.write(
            node,
            &[
                ("x", TreeValue::Double(f64::from(AT.0))),
                ("y", TreeValue::Double(f64::from(AT.1))),
                ("width", TreeValue::Double(f64::from(width))),
                ("height", TreeValue::Double(f64::from(height))),
            ],
        );
        receive_until(&mut client, "the configure for the size the plugin wrote", |app| {
            app.configure_log
                .iter()
                .any(|configure| configure.width == width && configure.height == height)
        });
        client.queue.flush().expect("the acknowledgement is sent");

        gate.stop_next_turn();
        gate.set_due(true);
        window.xdg_surface.set_window_geometry(0, 0, width, height);
        client.queue.flush().expect("the geometry is sent");
        gate.wait_stopped();
        let answers: Answers = Arc::default();
        sub.frame(&client.qh, Arc::clone(&answers));
        sub.attach(Some(&red), 0, 0);
        sub.damage(0, 0, 40, 40);
        sub.commit();
        window.surface.attach(Some(&green), 0, 0);
        window.surface.damage(0, 0, width, height);
        window.surface.commit();
        client.queue.flush().expect("the commits are sent");
        gate.arm();
        gate.go_on();

        receive_until(&mut client, "the frame callback of the subsurface's commit", |_| {
            answers.load(Ordering::SeqCst) > 0
        });
        gate.signal();
        assert!(
            gate.caught(),
            "the frame that drew the commits the wait took answered the subsurface's callback"
        );
        let inside = Point::new(AT.0 + SUB_AT.0 + 20, AT.1 + SUB_AT.1 + 20);
        assert_eq!(
            gate.drawn().pixel(inside),
            Some([255, 0, 0, 255]),
            "the frame that answered the subsurface's callback drew its commit"
        );
    });
}

/// Writes a window's size and, in the reply to that write, sends `next`. The reply comes on the frame's thread as the
/// drain that applied the write ends, so `next` is queued after that drain and applied by the frame's next one: the
/// frame's wait for frame parts. A write refused as stale because the compositor published meanwhile is built again
/// against the new serial, and sends nothing.
#[track_caller]
fn write_size_then(queue: &TreeQueue, serial: &AtomicU64, node: NodeId, (width, height): (f64, f64), next: &[TreeOp]) {
    type Reply = (Mutex<Option<Result<(), Code>>>, Condvar);
    let set = |key: &str, value: f64| TreeOp::Set {
        node,
        key: key.to_owned(),
        value: TreeValue::Double(value),
        timing: None,
    };
    let deadline = Instant::now() + session::TIMEOUT;
    loop {
        let reply: Arc<Reply> = Arc::default();
        let following = queue.clone();
        let next = next.to_vec();
        let answer = Arc::clone(&reply);
        queue.submit(
            serial.load(Ordering::SeqCst),
            TreeTransaction::new(vec![set("width", width), set("height", height)]),
            || true,
            move |serial, result| {
                if result.is_ok() {
                    following.submit(serial, TreeTransaction::new(next), || true, |_, _| {});
                }
                *answer.0.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some(result.map(|_| ()).map_err(|refusal| refusal.code));
                answer.1.notify_all();
            },
        );
        let (mut slot, _) = reply
            .1
            .wait_timeout_while(
                reply.0.lock().unwrap_or_else(PoisonError::into_inner),
                session::TIMEOUT,
                |slot| slot.is_none(),
            )
            .unwrap_or_else(PoisonError::into_inner);
        match slot.take().expect("the size write was answered") {
            Ok(()) => return,
            Err(code) => assert!(
                matches!(code, Code::StaleBase) && Instant::now() < deadline,
                "the size write was refused: {code:?}"
            ),
        }
    }
}

#[test]
fn a_new_window_whose_hold_ends_while_the_frame_waits_is_answered_the_frame_callback_of_its_first_buffer() {
    // A new window is held out of the picture until the plugin says it is placed, and a held window is answered no
    // frame callback. The plugin writes the held window's size, which the frame sends as a configure and waits for,
    // and says the window is placed in its next transaction, which the frame's wait for frame parts applies. The frame
    // answered its callbacks before the commit wait, while the window was held, and none after the hold ended, so the
    // callback asked for with the window's first buffer was answered by no frame: on a still screen its client waited
    // for ever. The client never commits the size, so the commit wait runs out, and the placement is queued as the
    // drain that applied the size ends, so the wait for frame parts is what applies it, every time.
    let serial = Arc::new(AtomicU64::new(0));
    let (plugin, mut hooks) = Plugin::new();
    let queue = hooks.queue.clone();
    let publish = Arc::clone(&hooks.publish);
    hooks.publish = {
        let serial = Arc::clone(&serial);
        Arc::new(move |mut batch: TreeBatch| {
            serial.store(batch.serial, Ordering::SeqCst);
            // The test says when the window is placed, so the stand-in does not hear that it is ready to be.
            batch
                .events
                .retain(|event| !matches!(event.event, TreeFrameInput::Ready));
            publish(batch);
        })
    };
    let (session, plugin, _gate) = start_with(plugin, hooks);
    session.run(move |session| {
        plugin.attach();
        let seat = plugin.wait_seat_node();
        plugin.write(seat, &[("builtin_motion", TreeValue::Bool(false))]);
        let mut client = Client::connect(session.socket());
        let window = client.create_window("org.example.held", "Held");
        let answers: Answers = Arc::default();
        window.surface.frame(&client.qh, Arc::clone(&answers));
        client.attach_buffer(&window.surface, 200, 150);
        let node = plugin.wait_window_node();

        write_size_then(&queue, &serial, node, (240.0, 180.0), &[TreeOp::Placed { node }]);
        // Nothing else changes, so no later frame is drawn to answer it.
        receive_until(&mut client, "the frame callback of the window's first buffer", |_| {
            answers.load(Ordering::SeqCst) > 0
        });
    });
}

#[test]
fn a_size_the_plugin_writes_in_the_transaction_the_wait_for_frame_parts_applies_reaches_the_client() {
    // An X11 window resized by its own border sometimes ended a step short of the pointer. The plugin wrote the drag's
    // last size in the transaction the frame's wait for frame parts applied, and that size was told to the client only in
    // the next frame. Xwayland's commit of the size before it was read first and put that size back on the node, so the
    // next frame told the client the older size and the plugin's was lost. Here the plugin writes a second size in the
    // reply to the first, which the wait for frame parts applies every time, and the client commits the first size while
    // the loop is held after that frame.
    let serial = Arc::new(AtomicU64::new(0));
    let (plugin, mut hooks) = Plugin::new();
    let queue = hooks.queue.clone();
    let publish = Arc::clone(&hooks.publish);
    hooks.publish = {
        let serial = Arc::clone(&serial);
        Arc::new(move |batch: TreeBatch| {
            serial.store(batch.serial, Ordering::SeqCst);
            publish(batch);
        })
    };
    let (session, plugin, gate) = start_with(plugin, hooks);
    session.run(move |session| {
        let (mut client, window, node) = map(session, &plugin);
        let set = |key: &str, value: f64| TreeOp::Set {
            node,
            key: key.to_owned(),
            value: TreeValue::Double(value),
            timing: None,
        };
        gate.arm();
        write_size_then(
            &queue,
            &serial,
            node,
            (240.0, 180.0),
            &[set("width", 280.0), set("height", 200.0)],
        );
        receive_until(&mut client, "the configure for the first size", |app| {
            app.configure_log
                .iter()
                .any(|configure| configure.width == 240 && configure.height == 180)
        });
        gate.wait_holding();
        let first = client.solid_buffer(240, 180, [0, 0, 255, 255]);
        window.xdg_surface.set_window_geometry(0, 0, 240, 180);
        window.surface.attach(Some(&first), 0, 0);
        window.surface.damage(0, 0, 240, 180);
        window.surface.commit();
        client.queue.flush().expect("the commit is sent");
        gate.signal();
        assert!(gate.caught(), "the frame that applied both sizes held the loop");
        receive_until(&mut client, "the configure for the second size", |app| {
            app.configure_log
                .iter()
                .any(|configure| configure.width == 280 && configure.height == 200)
        });
    });
}
