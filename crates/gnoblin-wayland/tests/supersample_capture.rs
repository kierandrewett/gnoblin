//! A scaled, supersampled output shows its windows where they are in every capture of it.
//!
//! An output at user scale `s` and supersample factor `f` composes at `s * f` pixels to a logical pixel and shows the
//! result at its mode. Two windows of known size and place (one drawn at buffer scale 1, one at buffer scale 4, the way
//! a client told the effective scale draws) are read back through every way a frame leaves the compositor:
//!
//! - the composed frame (`ControlHandle::screenshot`), which is what the IPC `capture.screen` answers with;
//! - the display frame (`screenshot_display`), the same frame averaged down to the mode, which is what `capture.screen`
//!   answers with for the `display` payload;
//! - `zwlr_screencopy_v1` of the whole output, which is what a screenshot tool asks for without a geometry, and which
//!   sizes its buffer from the mode: it is the display frame;
//! - `zwlr_screencopy_v1` of a region in logical coordinates, which is what it asks for with one.
//!
//! Each is compared with where the windows belong: a window at `(x, y)` with size `w x h` covers
//! `(x * e .. (x + w) * e, y * e .. (y + h) * e)` of a frame drawn at `e` pixels to a logical pixel, and nothing else
//! of the frame is the window's colour. A capture that is cropped or enlarged fails on the window's edges, and
//! the failure names the capture, the scale and the factor, so a wrong composition (the first two fail) and a wrong
//! screencopy (only the last two fail) read differently. The sequence of scale and factor changes ends where it began,
//! so state that outlives a change shows. The software renderer runs everywhere; the GLES and Vulkan sessions run where
//! the machine can create the renderer and say so when it cannot.

use gnoblin_wayland_testkit::session;

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use gnoblin_backend::headless::{DEFAULT_CONNECTOR, DEFAULT_MODE, Headless, HeadlessConfig};
use gnoblin_backend::render::renderer::RendererKind;
use gnoblin_render::transaction::TreeValue;
use gnoblin_render_frame::image::Image;
use gnoblin_types::{NodeId, OutputId, Point};
use session::plugin::Plugin;
use session::{Client, Handle, Session};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::xdg::xdg_output::zv1::client::{zxdg_output_manager_v1, zxdg_output_v1};
use wayland_protocols_wlr::screencopy::v1::client::{zwlr_screencopy_frame_v1, zwlr_screencopy_manager_v1};

const WAIT: Duration = Duration::from_secs(10);
/// The most a channel may differ from the colour it should have: the rounding of a GPU's blend.
const TOLERANCE: u8 = 2;
const BLACK: [u8; 3] = [0, 0, 0];
/// How far in from a window's edge the colour is probed, in pixels of the picture.
const EDGE: i32 = 3;

/// A window the test maps: where it is placed and how large it is in logical pixels, the scale its buffer is drawn at
/// and its colour.
#[derive(Clone, Copy)]
struct Wanted {
    at: (i32, i32),
    size: (i32, i32),
    buffer_scale: i32,
    rgb: [u8; 3],
}

const WINDOWS: [Wanted; 2] = [
    Wanted {
        at: (40, 30),
        size: (120, 90),
        buffer_scale: 1,
        rgb: [255, 0, 0],
    },
    Wanted {
        at: (200, 100),
        size: (100, 80),
        buffer_scale: 4,
        rgb: [0, 0, 255],
    },
];

/// Polls `check` until it holds, or fails with `what`.
#[track_caller]
fn until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "never saw {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[track_caller]
fn id_of(handle: &Handle, connector: &str) -> OutputId {
    until(&format!("an output named {connector}"), || {
        handle
            .windows()
            .output_details()
            .iter()
            .find(|output| output.name == connector)
            .map(|output| output.id)
    })
}

#[track_caller]
fn node_of(plugin: &Plugin, connector: &str) -> NodeId {
    until(&format!("a screen node for {connector}"), || {
        plugin
            .screen_nodes()
            .into_iter()
            .rfind(|node| plugin.published(*node, "connector") == Some(TreeValue::Text(connector.to_owned())))
    })
}

/// A frame a test reads: its size and the colour of every pixel, whichever way it was captured.
struct Shot {
    width: i32,
    height: i32,
    /// Rows of `[r, g, b]`.
    rgb: Vec<[u8; 3]>,
}

impl Shot {
    fn from_image(image: &Image) -> Self {
        let (width, height) = (image.size().width as i32, image.size().height as i32);
        let mut rgb = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let pixel = image.pixel(Point::new(x, y)).expect("a pixel inside the picture");
                rgb.push([pixel[0], pixel[1], pixel[2]]);
            }
        }
        Self { width, height, rgb }
    }

    fn pixel(&self, x: i32, y: i32) -> Option<[u8; 3]> {
        (x >= 0 && y >= 0 && x < self.width && y < self.height).then(|| self.rgb[(y * self.width + x) as usize])
    }
}

fn near(got: [u8; 3], want: [u8; 3]) -> bool {
    got.iter().zip(want).all(|(got, want)| got.abs_diff(want) <= TOLERANCE)
}

/// What `shot` should hold when it shows the output from logical `origin` at `per` pixels to a logical pixel, in
/// `size` pixels, with `WINDOWS` placed on a black desktop: every difference, as a line that names it.
fn mismatches(shot: &Shot, size: (i32, i32), origin: (i32, i32), per: i32) -> Vec<String> {
    let mut found = Vec::new();
    if (shot.width, shot.height) != size {
        found.push(format!(
            "the picture is {}x{} pixels, not {}x{}",
            shot.width, shot.height, size.0, size.1
        ));
        return found;
    }
    let expect = |found: &mut Vec<String>, what: &str, x: i32, y: i32, want: [u8; 3]| {
        let got = shot.pixel(x, y);
        if !got.is_some_and(|got| near(got, want)) {
            found.push(format!("{what}: pixel ({x}, {y}) is {got:?}, not {want:?}"));
        }
    };
    for (index, window) in WINDOWS.iter().enumerate() {
        // The window's edges in this picture, in its pixels.
        let left = (window.at.0 - origin.0) * per;
        let top = (window.at.1 - origin.1) * per;
        let right = (window.at.0 + window.size.0 - origin.0) * per;
        let bottom = (window.at.1 + window.size.1 - origin.1) * per;
        // A window outside this picture (a region that does not reach it) has nothing to check.
        if right <= 0 || bottom <= 0 || left >= shot.width || top >= shot.height {
            continue;
        }
        let (middle_x, middle_y) = ((left + right) / 2, (top + bottom) / 2);
        // A window's corners are rounded and the software renderer blends the outermost pixel of an edge: the colour is
        // probed three pixels in from each edge's middle, and black one pixel beyond it.
        for (what, x, y, want) in [
            ("inside the left edge", left + EDGE, middle_y, window.rgb),
            ("outside the left edge", left - 1, middle_y, BLACK),
            ("inside the right edge", right - 1 - EDGE, middle_y, window.rgb),
            ("outside the right edge", right, middle_y, BLACK),
            ("inside the top edge", middle_x, top + EDGE, window.rgb),
            ("outside the top edge", middle_x, top - 1, BLACK),
            ("inside the bottom edge", middle_x, bottom - 1 - EDGE, window.rgb),
            ("outside the bottom edge", middle_x, bottom, BLACK),
            ("the middle", middle_x, middle_y, window.rgb),
        ] {
            expect(&mut found, &format!("window {index} {what}"), x, y, want);
        }
    }
    // Far from every window the desktop is black: an enlarged picture has a window there.
    expect(&mut found, "the far corner", size.0 - 3, size.1 - 3, BLACK);
    found
}

/// What a probe connection to the session has been told, and the answers of the frame it is copying.
#[derive(Default, Debug)]
struct Seen {
    output_scale: Option<i32>,
    xdg_size: Option<(i32, i32)>,
    /// The buffer the last screencopy frame asked for: width, height, stride and format.
    buffer: Option<(u32, u32, u32, wl_shm::Format)>,
    ready: u32,
    failed: u32,
}

/// A screenshot client: a connection that binds the output and `zwlr_screencopy_manager_v1` and copies frames into shared memory.
struct Grabber {
    queue: EventQueue<Seen>,
    seen: Seen,
    qh: QueueHandle<Seen>,
    output: wl_output::WlOutput,
    shm: wl_shm::WlShm,
    screencopy: zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
    _keep: Vec<Box<dyn std::any::Any>>,
}

impl Grabber {
    fn connect(socket: &Path) -> Self {
        let stream = UnixStream::connect(socket).expect("the session is listening");
        stream.set_read_timeout(Some(WAIT)).expect("a read timeout");
        let connection = Connection::from_socket(stream).expect("a client connection");
        let (globals, queue) = registry_queue_init::<Seen>(&connection).expect("the global list");
        let qh = queue.handle();
        let output: wl_output::WlOutput = globals.bind(&qh, 1..=4, ()).expect("wl_output");
        let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).expect("wl_shm");
        let screencopy = globals.bind(&qh, 1..=3, ()).expect("zwlr_screencopy_manager_v1");
        let xdg: zxdg_output_manager_v1::ZxdgOutputManagerV1 = globals.bind(&qh, 1..=3, ()).expect("xdg-output");
        let xdg_output = xdg.get_xdg_output(&output, &qh, ());
        let mut grabber = Self {
            queue,
            seen: Seen::default(),
            qh,
            output,
            shm,
            screencopy,
            _keep: vec![Box::new(connection), Box::new(xdg), Box::new(xdg_output)],
        };
        grabber.roundtrip();
        grabber
    }

    fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.seen).expect("a round trip");
    }

    /// One screencopy frame of the output, or of `region` (x, y, width, height in logical pixels) of it, copied into
    /// shared memory: the picture, or why there is none. A copy answered `failed` is asked again, as a client does,
    /// until `WAIT` has passed.
    fn capture(&mut self, region: Option<(i32, i32, i32, i32)>) -> Result<Shot, String> {
        let deadline = Instant::now() + WAIT;
        loop {
            self.seen.buffer = None;
            let (ready, failed) = (self.seen.ready, self.seen.failed);
            let frame = match region {
                None => self.screencopy.capture_output(0, &self.output, &self.qh, ()),
                Some((x, y, width, height)) => {
                    self.screencopy
                        .capture_output_region(0, &self.output, x, y, width, height, &self.qh, ())
                }
            };
            while self.seen.buffer.is_none() && self.seen.failed == failed {
                self.roundtrip();
                if Instant::now() > deadline {
                    return Err("the frame never asked for a buffer".to_owned());
                }
            }
            if let Some((width, height, stride, format)) = self.seen.buffer {
                let length = (stride * height) as usize;
                let mut file: File = tempfile::tempfile().expect("a shared memory file");
                file.set_len(length as u64).expect("a file that big");
                let pool: wl_shm_pool::WlShmPool = self.shm.create_pool(file.as_fd(), length as i32, &self.qh, ());
                let buffer = pool.create_buffer(0, width as i32, height as i32, stride as i32, format, &self.qh, ());
                frame.copy(&buffer);
                while self.seen.ready == ready && self.seen.failed == failed {
                    self.roundtrip();
                    if Instant::now() > deadline {
                        return Err("the frame was never answered".to_owned());
                    }
                }
                if self.seen.ready > ready {
                    let mut bytes = vec![0u8; length];
                    file.seek(SeekFrom::Start(0)).expect("a seekable file");
                    file.read_exact(&mut bytes).expect("the copied pixels");
                    // `argb8888` and `xrgb8888` are little-endian words: blue is the first byte.
                    let rgb = bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .enumerate()
                        .filter(|(index, _)| (*index as u32 % (stride / 4)) < width)
                        .map(|(_, pixel)| [pixel[2], pixel[1], pixel[0]])
                        .collect();
                    return Ok(Shot {
                        width: width as i32,
                        height: height as i32,
                        rgb,
                    });
                }
            }
            if Instant::now() > deadline {
                return Err("the compositor kept answering `failed`".to_owned());
            }
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Seen {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_output::WlOutput, ()> for Seen {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Scale { factor } = event {
            state.output_scale = Some(factor);
        }
    }
}

impl Dispatch<zxdg_output_v1::ZxdgOutputV1, ()> for Seen {
    fn event(
        state: &mut Self,
        _: &zxdg_output_v1::ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_output_v1::Event::LogicalSize { width, height } = event {
            state.xdg_size = Some((width, height));
        }
    }
}

impl Dispatch<zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1, ()> for Seen {
    fn event(
        state: &mut Self,
        _: &zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format: WEnum::Value(format),
                width,
                height,
                stride,
            } => state.buffer = Some((width, height, stride, format)),
            zwlr_screencopy_frame_v1::Event::Ready { .. } => state.ready += 1,
            zwlr_screencopy_frame_v1::Event::Failed => state.failed += 1,
            _ => {}
        }
    }
}

delegate_noop!(Seen: ignore wl_shm::WlShm);
delegate_noop!(Seen: wl_shm_pool::WlShmPool);
delegate_noop!(Seen: ignore wl_buffer::WlBuffer);
delegate_noop!(Seen: zxdg_output_manager_v1::ZxdgOutputManagerV1);
delegate_noop!(Seen: zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1);

/// Maps a window of one colour and places it. The buffer is `size * buffer_scale` pixels at `buffer_scale`, so the window
/// is `size` logical pixels whichever the buffer scale is.
fn map_window(handle: &Handle, plugin: &Plugin, index: usize, wanted: &Wanted) -> Client {
    use std::io::Write;

    let mut client = Client::connect(handle.socket());
    let window = client.create_window("org.example.solid", &format!("Solid {index}"));
    let (width, height) = (wanted.size.0 * wanted.buffer_scale, wanted.size.1 * wanted.buffer_scale);
    let stride = width * 4;
    let mut file = tempfile::tempfile().expect("a shared memory file");
    let [red, green, blue] = wanted.rgb;
    let row: Vec<u8> = (0..width).flat_map(|_| [blue, green, red, 255]).collect();
    for _ in 0..height {
        file.write_all(&row).expect("a filled buffer");
    }
    let pool = client.shm.create_pool(file.as_fd(), stride * height, &client.qh, ());
    let buffer = pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, &client.qh, ());
    window.surface.set_buffer_scale(wanted.buffer_scale);
    window.surface.attach(Some(&buffer), 0, 0);
    window.surface.damage_buffer(0, 0, width, height);
    window.surface.commit();
    client.roundtrip();
    let nodes = plugin.wait_window_nodes(index + 1);
    plugin.write(
        nodes[index],
        &[
            ("x", TreeValue::Double(f64::from(wanted.at.0))),
            ("y", TreeValue::Double(f64::from(wanted.at.1))),
            ("width", TreeValue::Double(f64::from(wanted.size.0))),
            ("height", TreeValue::Double(f64::from(wanted.size.1))),
        ],
    );
    client
}

/// Reads every capture of the output at `scale` and `supersample` and returns what is wrong with each, as lines.
fn read_all(handle: &Handle, output: OutputId, grabber: &mut Grabber, scale: i32, supersample: i32) -> Vec<String> {
    let (mode_width, mode_height) = (DEFAULT_MODE.width as i32, DEFAULT_MODE.height as i32);
    let effective = scale * supersample;
    let composed_size = (mode_width * supersample, mode_height * supersample);
    // The logical size of the output, which the user's scale decides and the factor does not.
    let logical = (mode_width / scale, mode_height / scale);
    let mut found = Vec::new();
    let mut note = |capture: &str, lines: Vec<String>| {
        found.extend(lines.into_iter().map(|line| format!("{capture}: {line}")));
    };

    match handle.control.screenshot(output) {
        Some(image) => note(
            "composed frame",
            mismatches(&Shot::from_image(&image), composed_size, (0, 0), effective),
        ),
        None => note("composed frame", vec!["there is no picture".to_owned()]),
    }
    match handle.control.screenshot_display(output) {
        Some(image) => note(
            "display frame",
            mismatches(&Shot::from_image(&image), (mode_width, mode_height), (0, 0), scale),
        ),
        None => note("display frame", vec!["there is no picture".to_owned()]),
    }
    // What clients are told: the scale the output composes at and the logical size, which a factor does not change.
    grabber.roundtrip();
    if grabber.seen.output_scale != Some(effective) || grabber.seen.xdg_size != Some(logical) {
        note(
            "the output's announcement",
            vec![format!(
                "wl_output scale {:?} and xdg_output size {:?}, not {effective} and {logical:?}",
                grabber.seen.output_scale, grabber.seen.xdg_size
            )],
        );
    }
    // A screenshot of the whole output, with no geometry. Screenshot clients size their buffer from the mode, so the
    // buffer is the frame the display shows.
    match grabber.capture(None) {
        Ok(shot) => note(
            "screencopy of the output",
            mismatches(&shot, (mode_width, mode_height), (0, 0), scale),
        ),
        Err(why) => note("screencopy of the output", vec![why]),
    }
    // A screenshot of a region in logical pixels, which covers the first window and not the second. Its buffer is the
    // region at the scale of the frame the display shows.
    let (x, y, width, height) = (20, 10, 150, 120);
    match grabber.capture(Some((x, y, width, height))) {
        Ok(shot) => note(
            "screencopy of a region",
            mismatches(&shot, (width * scale, height * scale), (x, y), scale),
        ),
        Err(why) => note("screencopy of a region", vec![why]),
    }
    found
}

/// Runs the session on `kind` and reads every capture at each user scale and supersample factor.
fn captures_agree_on(kind: RendererKind) {
    let backend = match Headless::with_config(HeadlessConfig {
        renderer: kind,
        ..HeadlessConfig::default()
    }) {
        Ok(backend) => backend,
        Err(_) => {
            println!("skipping the {} renderer: the machine cannot create it", kind.name());
            return;
        }
    };
    let (plugin, hooks) = Plugin::new();
    let session = Session::start_on(backend, hooks);
    session.run(move |handle| {
        plugin.attach();
        let output = id_of(handle, DEFAULT_CONNECTOR);
        let screen = node_of(&plugin, DEFAULT_CONNECTOR);
        let _clients: Vec<Client> = WINDOWS
            .iter()
            .enumerate()
            .map(|(index, wanted)| map_window(handle, &plugin, index, wanted))
            .collect();
        let mut grabber = Grabber::connect(handle.socket());

        let mut failures = Vec::new();
        for (scale, supersample) in [(1, 1), (2, 1), (2, 2), (1, 2), (1, 1)] {
            let what = format!("{} at scale {scale} and supersample {supersample}", kind.name());
            plugin
                .apply(screen, &format!("scale={scale}\nsupersample={supersample}"))
                .unwrap_or_else(|refusal| panic!("{what}: the output refused its settings: {refusal}"));
            // The frame the windows are drawn in can lag the change by a frame or two: read until every capture
            // agrees, and report the last reading when they never do.
            let deadline = Instant::now() + WAIT;
            let wrong = loop {
                let wrong = read_all(handle, output, &mut grabber, scale, supersample);
                if wrong.is_empty() || Instant::now() > deadline {
                    break wrong;
                }
                std::thread::sleep(Duration::from_millis(20));
            };
            failures.extend(wrong.into_iter().map(|line| format!("{what}: {line}")));
        }
        assert!(
            failures.is_empty(),
            "a capture shows the windows somewhere else than they are:\n{}",
            failures.join("\n")
        );
    });
}

#[test]
fn every_capture_of_a_scaled_and_supersampled_output_shows_the_windows_where_they_are_on_software() {
    captures_agree_on(RendererKind::Software);
}

#[test]
fn every_capture_of_a_scaled_and_supersampled_output_shows_the_windows_where_they_are_on_gles() {
    captures_agree_on(RendererKind::Gles);
}

#[test]
fn every_capture_of_a_scaled_and_supersampled_output_shows_the_windows_where_they_are_on_vulkan() {
    captures_agree_on(RendererKind::Vulkan);
}
