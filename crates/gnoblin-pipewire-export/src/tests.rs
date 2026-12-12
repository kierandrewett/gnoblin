//! Failure-mode tests for the PipeWire export. Each test runs a private `pipewire` daemon. A
//! second client of that daemon lists the nodes it holds, as `pw-dump` would, so a node the
//! export should not have created, or should have removed, is seen exactly as a user would see it.
//!
//! Every test grants or refuses through [`Table::open`], the same call the portal consent flow
//! makes, never by reaching into the table.

use std::time::{Duration, Instant};

use gnoblin_capture::{Copied, Format, PixelFormat, SessionId, Stop, Table, Target};
use gnoblin_lock::{Capture, CaptureStream};
use gnoblin_render_frame::image::Image;
use gnoblin_types::{ClientId, NodeId, OutputId, Rect, Size, Tick, WindowId};

use super::testing::{Daemon, FrameConsumer, Observer};
use super::{CastBuffer, CastBuffers, ExportError, PipewireExport, PlaneSource, write_region};

const SIZE: Size = Size::new(64, 48);
/// The colour the headless window paints, as red, green and blue.
const WINDOW_COLOUR: [u8; 3] = [0xc0, 0x80, 0x40];
/// The same colour as the BGRx bytes of one stream pixel.
const WINDOW_PIXEL: [u8; 4] = [0x40, 0x80, 0xc0, 0x00];
/// The rate every stream of these tests is started at: 60 Hz, in millihertz.
const RATE: u32 = 60_000;

/// A source with nothing to copy. The lifecycle tests never reach a frame.
struct Nothing;

impl PlaneSource for Nothing {
    fn bounds(&self, _target: Target) -> Option<Rect> {
        Some(Rect::from_size(SIZE))
    }

    fn copy_into(&mut self, _target: Target, _region: Rect, _format: Format, _plane: &mut [u8]) -> Copied {
        Copied::Nothing
    }
}

/// A source that paints every pixel the window colour, standing in for a rendered output.
struct SolidSource;

impl PlaneSource for SolidSource {
    fn bounds(&self, _target: Target) -> Option<Rect> {
        Some(Rect::from_size(SIZE))
    }

    fn copy_into(&mut self, _target: Target, _region: Rect, _format: Format, plane: &mut [u8]) -> Copied {
        for pixel in plane.as_chunks_mut::<4>().0 {
            *pixel = WINDOW_PIXEL;
        }
        Copied::Copied
    }
}

fn format() -> Format {
    Format::new(SIZE, SIZE.width * 4, PixelFormat::Xrgb8888).expect("a valid format")
}

fn output() -> Target {
    Target::Output(OutputId::new(1))
}

fn owner() -> ClientId {
    ClientId::new(1)
}

fn intruder() -> ClientId {
    ClientId::new(2)
}

/// The `node.name` the export gives the stream of `session`.
fn stream_name(session: SessionId) -> String {
    format!("gnoblin-capture-{}", session.get())
}

#[test]
fn ungranted_session_is_refused_and_no_node_appears() {
    let daemon = Daemon::start();
    let observer = Observer::connect(&daemon.socket());
    let mut table = Table::new();
    let session = table.open(owner(), output(), CaptureStream::Requested, format());
    let mut export = PipewireExport::with_socket(daemon.socket());

    assert_eq!(
        export.start(&table, session, owner(), RATE),
        Err(ExportError::NotGranted)
    );
    assert_eq!(export.node_id(&table, session, owner()), Err(ExportError::NotExported));
    assert!(
        export.connection.is_none(),
        "a refused session must not connect to PipeWire"
    );
    observer.settle();
    assert_eq!(
        observer.node(&stream_name(session)),
        None,
        "a refused session must not create a node"
    );
}

#[test]
fn granted_session_gets_the_node_the_observer_sees() {
    let daemon = Daemon::start();
    let observer = Observer::connect(&daemon.socket());
    let mut table = Table::new();
    let session = table.open(owner(), output(), CaptureStream::Granted, format());
    let mut export = PipewireExport::with_socket(daemon.socket());

    let node = export
        .start(&table, session, owner(), RATE)
        .expect("a granted session starts");
    assert_eq!(export.node_id(&table, session, owner()), Ok(node));
    observer.wait_for(node);
}

#[test]
fn unknown_and_closed_sessions_are_refused() {
    let daemon = Daemon::start();
    let mut table = Table::new();
    let session = table.open(owner(), output(), CaptureStream::Granted, format());
    assert!(table.close(session).is_some());
    let mut export = PipewireExport::with_socket(daemon.socket());

    assert_eq!(export.start(&table, session, owner(), RATE), Err(ExportError::Unknown));
    assert_eq!(
        export.start(&table, SessionId::new(42), owner(), RATE),
        Err(ExportError::Unknown)
    );
    assert!(
        export.connection.is_none(),
        "a refused session must not connect to PipeWire"
    );
}

#[test]
fn stopped_session_is_refused() {
    let daemon = Daemon::start();
    let observer = Observer::connect(&daemon.socket());
    let mut table = Table::new();
    let session = table.open(owner(), output(), CaptureStream::Granted, format());
    assert!(table.stop(session, Stop::TargetGone));
    let mut export = PipewireExport::with_socket(daemon.socket());

    assert_eq!(export.start(&table, session, owner(), RATE), Err(ExportError::Stopped));
    assert!(
        export.connection.is_none(),
        "a stopped session must not connect to PipeWire"
    );
    observer.settle();
    assert_eq!(
        observer.node(&stream_name(session)),
        None,
        "a stopped session must not create a node"
    );
}

#[test]
fn only_the_owner_reads_the_node_id_and_starts_the_stream() {
    let daemon = Daemon::start();
    let observer = Observer::connect(&daemon.socket());
    let mut table = Table::new();
    let session = table.open(owner(), output(), CaptureStream::Granted, format());
    let mut export = PipewireExport::with_socket(daemon.socket());
    let node = export
        .start(&table, session, owner(), RATE)
        .expect("the owner starts the stream");
    observer.wait_for(node);

    assert_eq!(export.node_id(&table, session, intruder()), Err(ExportError::NotOwner));
    assert_eq!(
        export.start(&table, session, intruder(), RATE),
        Err(ExportError::NotOwner)
    );
    assert_eq!(export.node_id(&table, session, owner()), Ok(node));
}

#[test]
fn a_second_caller_gets_its_own_node_and_never_another_callers() {
    let daemon = Daemon::start();
    let observer = Observer::connect(&daemon.socket());
    let mut table = Table::new();
    let first = table.open(owner(), output(), CaptureStream::Granted, format());
    let second = table.open(intruder(), output(), CaptureStream::Granted, format());
    let mut export = PipewireExport::with_socket(daemon.socket());
    let first_node = export
        .start(&table, first, owner(), RATE)
        .expect("the owner starts its stream");

    assert_eq!(export.node_id(&table, first, intruder()), Err(ExportError::NotOwner));
    let second_node = export
        .start(&table, second, intruder(), RATE)
        .expect("the second caller starts its own stream");
    assert_ne!(first_node, second_node, "each caller's stream is a separate node");
    assert_eq!(export.node_id(&table, second, intruder()), Ok(second_node));
    assert_eq!(export.node_id(&table, second, owner()), Err(ExportError::NotOwner));
    assert_eq!(export.node_id(&table, first, owner()), Ok(first_node));
    observer.wait_for(second_node);
}

#[test]
fn owner_disconnect_tears_the_stream_down() {
    let daemon = Daemon::start();
    let observer = Observer::connect(&daemon.socket());
    let mut table = Table::new();
    let session = table.open(owner(), output(), CaptureStream::Granted, format());
    let mut export = PipewireExport::with_socket(daemon.socket());
    let node = export
        .start(&table, session, owner(), RATE)
        .expect("the owner starts the stream");
    observer.wait_for(node);

    assert_eq!(table.close_owner(owner()), 1);
    export.pump(&mut table, Tick::new(1), Capture::Desktop, &mut Nothing);

    assert!(!export.is_live(), "the stream ends with its owner");
    assert!(export.connection.is_none(), "no connection outlives the last stream");
    assert!(
        observer.wait_gone(&stream_name(session)),
        "the node leaves the registry"
    );
    assert_eq!(export.node_id(&table, session, owner()), Err(ExportError::Unknown));
}

/// The table has no revoke call: a grant is fixed when the session opens. Withdrawing consent
/// therefore reaches the export the only way the table allows, by stopping the session (here
/// the lock embargo), and the export must end the stream on that stop.
#[test]
fn revoked_grant_tears_the_stream_down() {
    let daemon = Daemon::start();
    let observer = Observer::connect(&daemon.socket());
    let mut table = Table::new();
    let session = table.open(owner(), output(), CaptureStream::Granted, format());
    let mut export = PipewireExport::with_socket(daemon.socket());
    let node = export
        .start(&table, session, owner(), RATE)
        .expect("the owner starts the stream");
    observer.wait_for(node);

    assert!(table.stop(session, Stop::Embargoed));
    export.pump(&mut table, Tick::new(1), Capture::Desktop, &mut Nothing);

    assert!(!export.is_live(), "a stopped session's stream ends");
    assert!(
        observer.wait_gone(&stream_name(session)),
        "the node leaves the registry"
    );
    assert_eq!(
        export.start(&table, session, owner(), RATE),
        Err(ExportError::Stopped),
        "a stopped session cannot be restarted"
    );
}

/// Drives `export` once per turn of a wait, on a tick of its own.
fn pump_of<'a>(
    export: &'a mut PipewireExport,
    table: &'a mut Table,
    source: &'a mut dyn PlaneSource,
) -> impl FnMut() + 'a {
    let mut tick = 0;
    move || {
        tick += 1;
        export.pump(table, Tick::new(tick), Capture::Desktop, source);
    }
}

/// A consumer of the export's node receives frames of the window colour, not empty or stale buffers.
#[test]
fn consumer_receives_frames_of_the_window_colour() {
    let daemon = Daemon::start();
    let mut table = Table::new();
    let session = table.open(owner(), output(), CaptureStream::Granted, format());
    let mut export = PipewireExport::with_socket(daemon.socket());
    let node = export
        .start(&table, session, owner(), RATE)
        .expect("a granted session starts");
    let consumer = FrameConsumer::connect(&daemon.socket(), node);

    let frame = consumer.wait_for_frame_pumping(
        "of the window colour",
        pump_of(&mut export, &mut table, &mut SolidSource),
        |frame| frame.is_solid(WINDOW_COLOUR),
    );
    assert_eq!((frame.width, frame.height), (SIZE.width, SIZE.height));
    assert!(
        consumer.frames().iter().all(|frame| frame.is_solid(WINDOW_COLOUR)),
        "every frame is the window colour"
    );
}

/// The longest one `pump` may take while its consumer reads nothing. A pump is one non-blocking turn of the
/// connection plus at most one frame copy, a few milliseconds; the bound is far above that so a loaded machine does
/// not trip it, and far below a blocked pump, which is as long as the stall.
const PUMP_BOUND: Duration = Duration::from_millis(250);

/// A consumer that has stopped reading does not hold the producer: every pump (the call the compositor's frame loop
/// makes) returns at once however long the consumer stays silent, the buffers a silent consumer holds are not
/// waited for, and when the consumer reads again frames flow again without a new stream.
fn a_stalled_consumer_never_blocks_the_pump(target: Target) {
    let daemon = Daemon::start();
    let mut table = Table::new();
    let session = table.open(owner(), target, CaptureStream::Granted, format());
    let mut export = PipewireExport::with_socket(daemon.socket());
    let node = export
        .start(&table, session, owner(), RATE)
        .expect("a granted session starts");
    let consumer = FrameConsumer::connect(&daemon.socket(), node);
    consumer.wait_for_frame_pumping(
        "before the stall",
        pump_of(&mut export, &mut table, &mut SolidSource),
        |frame| frame.is_solid(WINDOW_COLOUR),
    );

    // The consumer's loop is not iterated from here: its process callback never runs and it returns no buffer.
    let started = Instant::now();
    let mut slowest = Duration::ZERO;
    let mut pumps = 0u32;
    let mut tick = 10_000;
    while started.elapsed() < Duration::from_millis(2000) {
        tick += 1;
        let before = Instant::now();
        export.pump(&mut table, Tick::new(tick), Capture::Desktop, &mut SolidSource);
        slowest = slowest.max(before.elapsed());
        pumps += 1;
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        slowest < PUMP_BOUND,
        "the slowest of {pumps} pumps took {slowest:?} while the consumer was silent"
    );
    assert!(pumps > 50, "the loop kept turning for the whole stall: {pumps} pumps");
    assert!(export.is_live(), "a silent consumer does not end its stream");
    assert_eq!(
        table.get(session).map(|entry| entry.stopped()),
        Some(None),
        "and does not stop the session"
    );

    consumer.forget();
    consumer.wait_for_frame_pumping(
        "after the consumer reads again",
        pump_of(&mut export, &mut table, &mut SolidSource),
        |frame| frame.is_solid(WINDOW_COLOUR),
    );
}

#[test]
fn a_stalled_consumer_of_an_output_never_blocks_the_pump() {
    a_stalled_consumer_never_blocks_the_pump(output());
}

#[test]
fn a_stalled_consumer_of_a_view_never_blocks_the_pump() {
    a_stalled_consumer_never_blocks_the_pump(Target::View(NodeId::new(5)));
}

/// A source whose target is drawn at a size the test changes, painting every pixel one colour.
struct Resizable {
    size: Size,
    colour: [u8; 4],
}

impl PlaneSource for Resizable {
    fn bounds(&self, _target: Target) -> Option<Rect> {
        Some(Rect::from_size(self.size))
    }

    fn copy_into(&mut self, _target: Target, _region: Rect, _format: Format, plane: &mut [u8]) -> Copied {
        for pixel in plane.as_chunks_mut::<4>().0 {
            *pixel = self.colour;
        }
        Copied::Copied
    }
}

/// A stream of a View or a window is the target at the size it is drawn at: when it grows and shrinks, the consumer
/// is renegotiated to the new size and receives whole pictures of it, not a crop of the size the stream started at.
fn a_stream_follows_the_size_its_target_is_drawn_at(target: Target) {
    let daemon = Daemon::start();
    let mut table = Table::new();
    let view = target;
    let session = table.open(owner(), view, CaptureStream::Granted, format());
    let mut export = PipewireExport::with_socket(daemon.socket());
    let node = export
        .start(&table, session, owner(), RATE)
        .expect("a granted session starts");
    let consumer = FrameConsumer::connect(&daemon.socket(), node);
    let mut source = Resizable {
        size: SIZE,
        colour: WINDOW_PIXEL,
    };

    consumer.wait_for_frame_pumping(
        "of the View at its first size",
        pump_of(&mut export, &mut table, &mut source),
        |frame| frame.is_solid(WINDOW_COLOUR) && (frame.width, frame.height) == (SIZE.width, SIZE.height),
    );
    for grown in [Size::new(96, 80), Size::new(40, 24)] {
        source.size = grown;
        let frame = consumer.wait_for_frame_pumping(
            "of the View at its new size",
            pump_of(&mut export, &mut table, &mut source),
            |frame| frame.is_solid(WINDOW_COLOUR) && (frame.width, frame.height) == (grown.width, grown.height),
        );
        assert!(frame.is_whole(), "the picture is exactly the View's size");
        assert_eq!(
            table.get(session).map(|entry| entry.format().size()),
            Some(grown),
            "the session's shape followed the View"
        );
    }
}

#[test]
fn a_view_stream_follows_the_size_the_view_is_drawn_at() {
    a_stream_follows_the_size_its_target_is_drawn_at(Target::View(NodeId::new(5)));
}

#[test]
fn a_window_stream_follows_the_size_the_window_is_drawn_at() {
    a_stream_follows_the_size_its_target_is_drawn_at(Target::Window(WindowId::new(5)));
}

/// A View whose picture is drawn at a size the test changes, one colour, with the tick it was drawn at.
struct Redrawn {
    size: Size,
    drawn: Tick,
}

impl PlaneSource for Redrawn {
    fn bounds(&self, _target: Target) -> Option<Rect> {
        Some(Rect::from_size(self.size))
    }

    fn drawn_at(&self, _target: Target) -> Option<Tick> {
        Some(self.drawn)
    }

    fn copy_into(&mut self, _target: Target, _region: Rect, _format: Format, plane: &mut [u8]) -> Copied {
        for pixel in plane.as_chunks_mut::<4>().0 {
            *pixel = WINDOW_PIXEL;
        }
        Copied::Copied
    }
}

/// A picture drawn at a new size waits for the daemon to fix the format of that size: the pump that sees the size
/// offers it and sends nothing, the stream is not due until the daemon answers (a buffer it holds is of the size
/// before, and a picture put in one would count as sent without reaching the consumer), and the picture then reaches
/// the consumer at the new size although the View is not drawn again.
#[test]
fn a_picture_of_a_new_size_waits_for_the_format_of_that_size() {
    let daemon = Daemon::start();
    let mut table = Table::new();
    let session = table.open(owner(), Target::View(NodeId::new(5)), CaptureStream::Granted, format());
    let mut export = PipewireExport::with_socket(daemon.socket());
    let node = export
        .start(&table, session, owner(), RATE)
        .expect("a granted session starts");
    let consumer = FrameConsumer::connect(&daemon.socket(), node);
    let mut source = Redrawn {
        size: SIZE,
        drawn: Tick::new(1),
    };
    consumer.wait_for_frame_pumping(
        "of the first picture",
        pump_of(&mut export, &mut table, &mut source),
        |frame| frame.is_solid(WINDOW_COLOUR) && (frame.width, frame.height) == (SIZE.width, SIZE.height),
    );

    let smaller = Size::new(40, 24);
    source.size = smaller;
    source.drawn = Tick::new(2);
    // One interval at 60 Hz and some, so the pump below is not held back by the rate.
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(
        export.pump(&mut table, Tick::new(1000), Capture::Desktop, &mut source),
        0,
        "the pump that sees the new size offers it and sends nothing"
    );
    assert_eq!(
        table.get(session).map(|entry| entry.format().size()),
        Some(smaller),
        "the session took the new shape"
    );
    assert_eq!(
        export.next_due(&table, &source),
        None,
        "a stream waiting for its format is not polled"
    );
    assert!(
        export.due_targets(&table).is_empty(),
        "and wants no picture until the format is fixed"
    );

    let frame = consumer.wait_for_frame_pumping(
        "of the picture at its new size",
        pump_of(&mut export, &mut table, &mut source),
        |frame| frame.is_solid(WINDOW_COLOUR) && (frame.width, frame.height) == (smaller.width, smaller.height),
    );
    assert!(frame.is_whole(), "the picture is exactly the View's new size");
}

/// A frame of a window that shrank below the size the stream negotiated holds none of the pixels around the window:
/// what lies past the window's own rectangle is black, never the desktop beside it, even before the renegotiation.
#[test]
fn a_frame_never_carries_pixels_past_the_targets_own_rectangle() {
    let red = [0xff, 0x00, 0x00, 0xff].repeat(8 * 8);
    let image = Image::new(Size::new(8, 8), 8 * 4, red).expect("an image of red pixels");
    // The window is the 3 by 2 rectangle at (2, 1), and the stream still has its old 6 by 4 shape.
    let negotiated = Format::new(Size::new(6, 4), 24, PixelFormat::Xrgb8888).expect("a valid format");
    let mut plane = vec![0x55_u8; 6 * 4 * 4];
    assert_eq!(
        write_region(&image, Rect::new(2, 1, 3, 2), negotiated, &mut plane),
        Copied::Copied
    );
    let pixel = |x: usize, y: usize| -> [u8; 4] { plane[(y * 6 + x) * 4..][..4].try_into().expect("four bytes") };
    for y in 0..4 {
        for x in 0..6 {
            let inside = x < 3 && y < 2;
            let want = if inside {
                [0x00, 0x00, 0xff, 0xff]
            } else {
                [0, 0, 0, 0xff]
            };
            assert_eq!(pixel(x, y), want, "pixel ({x}, {y})");
        }
    }
}

/// The size of an output is the output's, not the stream's to follow: a stream of one keeps the shape it was
/// negotiated in, and the picture is cut or padded to it.
#[test]
fn an_output_stream_keeps_the_size_it_started_with() {
    let daemon = Daemon::start();
    let mut table = Table::new();
    let session = table.open(owner(), output(), CaptureStream::Granted, format());
    let mut export = PipewireExport::with_socket(daemon.socket());
    let node = export
        .start(&table, session, owner(), RATE)
        .expect("a granted session starts");
    let consumer = FrameConsumer::connect(&daemon.socket(), node);
    let mut source = Resizable {
        size: Size::new(96, 80),
        colour: WINDOW_PIXEL,
    };
    consumer.wait_for_frame_pumping(
        "of the output at the size the stream started with",
        pump_of(&mut export, &mut table, &mut source),
        |frame| frame.is_solid(WINDOW_COLOUR) && (frame.width, frame.height) == (SIZE.width, SIZE.height),
    );
    consumer.listen_pumping(
        Duration::from_millis(500),
        pump_of(&mut export, &mut table, &mut source),
    );
    assert!(
        consumer
            .frames()
            .iter()
            .all(|frame| (frame.width, frame.height) == (SIZE.width, SIZE.height)),
        "no frame of another size arrived"
    );
}

/// The lock ends the stream of a View whether or not anyone reads it: the node leaves the daemon without a frame
/// ever being asked for, and a stream of an output the lock scene may show goes on.
#[test]
fn the_lock_ends_a_view_stream_nobody_reads_and_leaves_an_output_stream_alone() {
    let daemon = Daemon::start();
    let observer = Observer::connect(&daemon.socket());
    let mut table = Table::new();
    let view = table.open(owner(), Target::View(NodeId::new(5)), CaptureStream::Granted, format());
    let screen = table.open(owner(), output(), CaptureStream::Granted, format());
    let mut export = PipewireExport::with_socket(daemon.socket());
    let view_node = export.start(&table, view, owner(), RATE).expect("a View stream starts");
    let screen_node = export
        .start(&table, screen, owner(), RATE)
        .expect("an output stream starts");
    observer.wait_for(view_node);
    observer.wait_for(screen_node);

    // Several turns while the lock scene is up: a stream the lock refuses is stopped on the first.
    for tick in 1..=5 {
        export.pump(&mut table, Tick::new(tick), Capture::LockScene, &mut Nothing);
    }
    assert!(
        observer.wait_gone(&stream_name(view)),
        "the lock removed the View's node although nobody read it"
    );
    assert_eq!(
        table.get(view).and_then(|entry| entry.stopped()),
        Some(Stop::Embargoed),
        "the View's session is stopped for the lock"
    );
    assert_eq!(
        observer.node(&stream_name(screen)),
        Some(screen_node),
        "an output the lock scene may show keeps its stream"
    );
    assert_eq!(
        export.start(&table, view, owner(), RATE),
        Err(ExportError::Stopped),
        "a View stream does not come back when the lock is released"
    );
}

/// A window is desktop content and the lock scene is not a window: the lock ends a window's stream although nobody
/// reads it, and the stream does not come back when the lock is released.
#[test]
fn the_lock_ends_a_window_stream_nobody_reads() {
    let daemon = Daemon::start();
    let observer = Observer::connect(&daemon.socket());
    let mut table = Table::new();
    let window = table.open(
        owner(),
        Target::Window(WindowId::new(6)),
        CaptureStream::Granted,
        format(),
    );
    let mut export = PipewireExport::with_socket(daemon.socket());
    let node = export
        .start(&table, window, owner(), RATE)
        .expect("a window stream starts");
    observer.wait_for(node);

    for tick in 1..=5 {
        export.pump(&mut table, Tick::new(tick), Capture::LockScene, &mut Nothing);
    }
    assert!(
        observer.wait_gone(&stream_name(window)),
        "the lock removed the window's node although nobody read it"
    );
    assert_eq!(
        table.get(window).and_then(|entry| entry.stopped()),
        Some(Stop::Embargoed)
    );
    assert_eq!(
        export.start(&table, window, owner(), RATE),
        Err(ExportError::Stopped),
        "a window stream does not come back when the lock is released"
    );
}

/// A window that is gone ends its stream cleanly: a stream being read whose window has no bounds any more is stopped
/// by the table, and the next pump drops the node. The stream is not restarted.
#[test]
fn a_window_stream_ends_when_the_window_is_gone() {
    /// A window that is there until the test takes it away.
    struct Switch {
        present: bool,
    }
    impl PlaneSource for Switch {
        fn bounds(&self, _target: Target) -> Option<Rect> {
            self.present.then(|| Rect::from_size(SIZE))
        }
        fn copy_into(&mut self, _target: Target, _region: Rect, _format: Format, plane: &mut [u8]) -> Copied {
            for pixel in plane.as_chunks_mut::<4>().0 {
                *pixel = WINDOW_PIXEL;
            }
            Copied::Copied
        }
    }
    let daemon = Daemon::start();
    let mut table = Table::new();
    let window = table.open(
        owner(),
        Target::Window(WindowId::new(6)),
        CaptureStream::Granted,
        format(),
    );
    let mut export = PipewireExport::with_socket(daemon.socket());
    let node = export
        .start(&table, window, owner(), RATE)
        .expect("a window stream starts");
    let consumer = FrameConsumer::connect(&daemon.socket(), node);
    let mut source = Switch { present: true };
    consumer.wait_for_frame_pumping(
        "of the window",
        pump_of(&mut export, &mut table, &mut source),
        |frame| frame.is_solid(WINDOW_COLOUR),
    );

    source.present = false;
    consumer.listen_pumping(
        Duration::from_millis(500),
        pump_of(&mut export, &mut table, &mut source),
    );
    assert!(
        consumer.observer.wait_gone(&stream_name(window)),
        "the window's node left the daemon with the window"
    );
    assert_eq!(
        table.get(window).and_then(|entry| entry.stopped()),
        Some(Stop::TargetGone)
    );
}

/// Another colour, as the BGRx bytes of one stream pixel.
const OTHER_PIXEL: [u8; 4] = [0x10, 0x20, 0x30, 0x00];
/// The same colour as red, green and blue.
const OTHER_COLOUR: [u8; 3] = [0x30, 0x20, 0x10];

/// A source whose picture is the one drawn at `drawn`, painted one colour.
struct TickedSource {
    drawn: Tick,
    colour: [u8; 4],
}

impl PlaneSource for TickedSource {
    fn bounds(&self, _target: Target) -> Option<Rect> {
        Some(Rect::from_size(SIZE))
    }

    fn drawn_at(&self, _target: Target) -> Option<Tick> {
        Some(self.drawn)
    }

    fn copy_into(&mut self, _target: Target, _region: Rect, _format: Format, plane: &mut [u8]) -> Copied {
        for pixel in plane.as_chunks_mut::<4>().0 {
            *pixel = self.colour;
        }
        Copied::Copied
    }
}

/// A stream is paced by its target's pictures: a picture is sent once however often the stream is pumped, and the
/// next goes when the next picture is drawn. The first frame the consumer gets after it linked is sent once more, in
/// case the daemon dropped it, and only that one.
#[test]
fn a_picture_is_sent_once_and_the_next_when_one_is_drawn() {
    let daemon = Daemon::start();
    let mut table = Table::new();
    let session = table.open(owner(), output(), CaptureStream::Granted, format());
    let mut export = PipewireExport::with_socket(daemon.socket());
    let node = export
        .start(&table, session, owner(), RATE)
        .expect("a granted session starts");
    let consumer = FrameConsumer::connect(&daemon.socket(), node);
    let mut source = TickedSource {
        drawn: Tick::new(1),
        colour: WINDOW_PIXEL,
    };
    consumer.wait_for_frame_pumping(
        "of the first picture",
        pump_of(&mut export, &mut table, &mut source),
        |frame| frame.is_solid(WINDOW_COLOUR),
    );
    consumer.listen_pumping(
        Duration::from_millis(500),
        pump_of(&mut export, &mut table, &mut source),
    );
    let first = consumer.frames().len();
    assert!(
        (1..=2).contains(&first),
        "a still picture is sent once, and the first one again for the consumer that just linked, however often the \
         stream is pumped: {first} frames"
    );

    source.drawn = Tick::new(2);
    source.colour = OTHER_PIXEL;
    consumer.wait_for_frame_pumping(
        "of the second picture",
        pump_of(&mut export, &mut table, &mut source),
        |frame| frame.is_solid(OTHER_COLOUR),
    );
    consumer.listen_pumping(
        Duration::from_millis(300),
        pump_of(&mut export, &mut table, &mut source),
    );
    assert_eq!(consumer.frames().len(), first + 1, "the new picture is sent once");
}

/// A target drawn faster than the stream's rate is cast at that rate, not faster; a picture drawn before the interval
/// is up waits for it, and the export says when that is.
#[test]
fn a_target_drawn_on_every_pump_is_cast_at_the_streams_rate() {
    let daemon = Daemon::start();
    let mut table = Table::new();
    let session = table.open(owner(), output(), CaptureStream::Granted, format());
    let mut export = PipewireExport::with_socket(daemon.socket());
    let node = export
        .start(&table, session, owner(), RATE)
        .expect("a granted session starts");
    let consumer = FrameConsumer::connect(&daemon.socket(), node);
    let mut source = TickedSource {
        drawn: Tick::new(1),
        colour: WINDOW_PIXEL,
    };
    consumer.wait_for_frame_pumping(
        "of the first picture",
        pump_of(&mut export, &mut table, &mut source),
        |frame| frame.is_solid(WINDOW_COLOUR),
    );
    consumer.forget();

    let mut drawn = 1;
    let started = Instant::now();
    consumer.listen_pumping(Duration::from_secs(1), || {
        drawn += 1;
        source.drawn = Tick::new(drawn);
        export.pump(&mut table, Tick::new(drawn), Capture::Desktop, &mut source);
    });
    let seconds = started.elapsed().as_secs_f64();
    let frames = consumer.frames().len();
    assert!(drawn > 100, "the target was drawn on every pump: {drawn} pictures");
    // 60 Hz over the time listened, and two frames of slack: one for the edges of the window, and one for the frame a
    // late pump may send early to keep the rate (the interval counts from when a frame was due).
    let most = (seconds * 60.0).ceil() as usize + 2;
    assert!(
        frames <= most,
        "{frames} frames of {drawn} pictures in {seconds:.2} s: no more than {most} at 60 Hz"
    );
    assert!(frames >= 20, "the frames kept flowing: {frames} in {seconds:.2} s");

    // A picture drawn just after one was sent waits for the interval, and the export names when it is up.
    let deadline = Instant::now() + Duration::from_secs(5);
    let sent_at = loop {
        assert!(Instant::now() < deadline, "a frame is sent within 5 s");
        drawn += 1;
        source.drawn = Tick::new(drawn);
        if export.pump(&mut table, Tick::new(drawn), Capture::Desktop, &mut source) == 1 {
            break Instant::now();
        }
        // The consumer reads, so it gives its buffers back.
        consumer.listen(Duration::from_millis(1));
    };
    drawn += 1;
    source.drawn = Tick::new(drawn);
    let due = export
        .next_due(&table, &source)
        .expect("a picture that has not been sent is due");
    assert!(
        due <= sent_at + Duration::from_millis(17),
        "the next picture is due no later than one interval at 60 Hz after the last frame: {:?} after",
        due.saturating_duration_since(sent_at)
    );
    if Instant::now() < due {
        assert!(
            export.due_targets(&table).is_empty(),
            "before the interval is up no target wants a picture"
        );
        assert_eq!(
            export.pump(&mut table, Tick::new(drawn), Capture::Desktop, &mut source),
            0,
            "and a picture drawn before it waits"
        );
    }
    consumer.listen(due.saturating_duration_since(Instant::now()));
    assert_eq!(
        export.due_targets(&table),
        vec![output()],
        "once it is up the stream's target wants a picture"
    );
    assert_eq!(
        export.pump(&mut table, Tick::new(drawn), Capture::Desktop, &mut source),
        1,
        "and the pump sends it"
    );
    assert_eq!(
        export.next_due(&table, &source),
        None,
        "nothing is due once the newest picture is sent"
    );
}

/// [`write_region`] writes every pixel as the rule says, wherever the region lies against the image and the plane:
/// the image's pixel turned to BGRA (with an opaque fourth byte for BGRx) inside the region and the image, black
/// everywhere else.
#[test]
fn write_region_writes_every_pixel_by_the_rule_wherever_the_region_lies() {
    let image_size = Size::new(5, 4);
    let data: Vec<u8> = (0..image_size.width * image_size.height)
        .flat_map(|index| {
            let value = index as u8;
            [
                value,
                value.wrapping_add(64),
                value.wrapping_add(128),
                value.wrapping_add(192),
            ]
        })
        .collect();
    // A padded stride, so a row's end is not the next row's start.
    let stride = image_size.width as usize * 4 + 8;
    let padded: Vec<u8> = data
        .chunks(image_size.width as usize * 4)
        .flat_map(|row| row.iter().copied().chain([0xee; 8]))
        .collect();
    let image = Image::new(image_size, stride, padded).expect("an image");
    let plane_size = Size::new(4, 3);
    for pixel in [PixelFormat::Argb8888, PixelFormat::Xrgb8888] {
        let format = Format::new(plane_size, plane_size.width * 4 + 4, pixel).expect("a format");
        for x in -6..=7 {
            for y in -5..=6 {
                for (width, height) in [(1, 1), (2, 3), (4, 3), (9, 9)] {
                    let region = Rect::new(x, y, width, height);
                    let mut plane = vec![0x55_u8; format.bytes().expect("a length")];
                    assert_eq!(write_region(&image, region, format, &mut plane), Copied::Copied);
                    for row in 0..plane_size.height {
                        for column in 0..plane_size.width {
                            let inside = column < width && row < height;
                            let [red, green, blue, alpha] = if inside {
                                image
                                    .pixel(gnoblin_types::Point::new(x + column as i32, y + row as i32))
                                    .unwrap_or([0; 4])
                            } else {
                                [0; 4]
                            };
                            let alpha = if pixel == PixelFormat::Xrgb8888 { 0xff } else { alpha };
                            let at = (row * format.stride() + column * 4) as usize;
                            assert_eq!(
                                plane[at..at + 4],
                                [blue, green, red, alpha],
                                "{pixel:?} region {region:?}, plane pixel ({column}, {row})"
                            );
                        }
                    }
                    let tail = (plane_size.width * 4) as usize;
                    for row in 0..plane_size.height as usize {
                        let padding = &plane[row * format.stride() as usize + tail..][..4];
                        assert_eq!(padding, [0x55; 4], "the stride's padding is left alone");
                    }
                }
            }
        }
    }
}

/// The test helpers and the export open connections from parallel test threads. `pw_init` is not safe
/// to call from two threads at once, and a second `Once` beside the export's own made it so: the
/// workspace test run died with SIGSEGV in this binary. Every caller goes through one `Once`.
#[test]
fn concurrent_callers_initialise_pipewire_through_one_once() {
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(16));
    let threads: Vec<_> = (0..16)
        .map(|_| {
            let barrier = std::sync::Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                super::init_pipewire();
            })
        })
        .collect();
    for thread in threads {
        thread.join().expect("no caller crashes or panics");
    }
}

/// The DRM modifier of a linear buffer.
const LINEAR: u64 = 0;

/// Stand-ins for GPU buffers: memfds of one frame each, which the daemon passes on as dmabufs without looking inside,
/// and a file of each for the source to write through.
fn gpu_buffers() -> (CastBuffers, Vec<std::fs::File>) {
    let stride = SIZE.width * 4;
    let mut files = Vec::new();
    let buffers = (0..4)
        .map(|_| {
            let fd = rustix::fs::memfd_create("gnoblin-cast-test", rustix::fs::MemfdFlags::CLOEXEC).expect("a memfd");
            let file = std::fs::File::from(fd.try_clone().expect("the memfd duplicates"));
            file.set_len(u64::from(stride * SIZE.height))
                .expect("the memfd takes a frame");
            files.push(file);
            CastBuffer { fd, offset: 0, stride }
        })
        .collect();
    (
        CastBuffers {
            modifier: LINEAR,
            buffers,
        },
        files,
    )
}

/// A source that paints a GPU buffer [`WINDOW_PIXEL`] (through the stand-in's file) and shared memory
/// [`OTHER_PIXEL`], so a frame says which way it came.
struct GpuSource {
    files: Vec<std::fs::File>,
}

impl PlaneSource for GpuSource {
    fn bounds(&self, _target: Target) -> Option<Rect> {
        Some(Rect::from_size(SIZE))
    }

    fn copy_into(&mut self, _target: Target, _region: Rect, _format: Format, plane: &mut [u8]) -> Copied {
        for pixel in plane.as_chunks_mut::<4>().0 {
            *pixel = OTHER_PIXEL;
        }
        Copied::Copied
    }

    fn copy_into_buffer(&mut self, _session: SessionId, _target: Target, region: Rect, buffer: usize) -> Copied {
        let Some(file) = self.files.get(buffer) else {
            return Copied::Nothing;
        };
        let bytes = WINDOW_PIXEL.repeat(region.width as usize * region.height as usize);
        match std::os::unix::fs::FileExt::write_all_at(file, &bytes, 0) {
            Ok(()) => Copied::Copied,
            Err(_) => Copied::Nothing,
        }
    }
}

/// A stream that offers GPU buffers hands them to a consumer whose format names their modifier: every frame arrives
/// in one of them, written by the source's GPU copy, never by the shared-memory fill.
#[test]
fn a_consumer_that_names_the_modifier_is_handed_the_gpu_buffers() {
    let daemon = Daemon::start();
    let mut table = Table::new();
    let session = table.open(owner(), output(), CaptureStream::Granted, format());
    let mut export = PipewireExport::with_socket(daemon.socket());
    let (buffers, files) = gpu_buffers();
    let node = export
        .start_offering(&table, session, owner(), RATE, Some(buffers))
        .expect("a granted session starts");
    let consumer = FrameConsumer::connect_taking_modifier(&daemon.socket(), node, LINEAR);
    let mut source = GpuSource { files };
    consumer.wait_for_frame_pumping(
        "in a GPU buffer",
        pump_of(&mut export, &mut table, &mut source),
        |frame| frame.is_solid(WINDOW_COLOUR) && (frame.width, frame.height) == (SIZE.width, SIZE.height),
    );
    let (gpu, gpu_frames) = consumer.gpu();
    assert!(gpu, "the format the consumer took names the modifier");
    assert_eq!(gpu_frames, consumer.frames().len(), "every frame came in a GPU buffer");
    assert!(
        consumer.frames().iter().all(|frame| frame.is_solid(WINDOW_COLOUR)),
        "no frame was filled in shared memory"
    );
}

/// Shared memory stays the negotiated alternative: a consumer whose format names no modifier takes the second format a
/// stream with GPU buffers offers, and the stream fills memfds it made for it.
#[test]
fn a_consumer_without_the_modifier_takes_shared_memory_from_a_stream_that_offers_gpu_buffers() {
    let daemon = Daemon::start();
    let mut table = Table::new();
    let session = table.open(owner(), output(), CaptureStream::Granted, format());
    let mut export = PipewireExport::with_socket(daemon.socket());
    let (buffers, files) = gpu_buffers();
    let node = export
        .start_offering(&table, session, owner(), RATE, Some(buffers))
        .expect("a granted session starts");
    let consumer = FrameConsumer::connect(&daemon.socket(), node);
    let mut source = GpuSource { files };
    consumer.wait_for_frame_pumping(
        "in shared memory",
        pump_of(&mut export, &mut table, &mut source),
        |frame| frame.is_solid(OTHER_COLOUR) && (frame.width, frame.height) == (SIZE.width, SIZE.height),
    );
    assert_eq!(consumer.gpu(), (false, 0), "no frame came in a GPU buffer");
}
