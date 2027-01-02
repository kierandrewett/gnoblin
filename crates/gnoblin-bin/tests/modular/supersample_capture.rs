//! Every capture of a scaled, supersampled output shows a window where the tree has it.
//!
//! The session is the shipped binary with the bundled plugins on a headless output whose scale and supersample factor the
//! test sets, once in `config.kdl` and once live with `gnoblinctl output call apply`. A client maps a window of one colour
//! and the window policy places it; the tree then says where the window is, in logical pixels. The output is read back every
//! way a frame leaves the compositor:
//!
//! - the IPC `capture.screen`, the composed frame (`mode * supersample` pixels) and, with the `display` payload, the same
//!   frame averaged down to the mode;
//! - `zwlr_screencopy_v1` of the whole output, which is what a screenshot tool without a geometry asks for. Such a tool
//!   sizes its buffer from the mode, so what it is given is the frame the display shows;
//! - the screenshot tool `grim`, when it is installed: of the whole output, and of a region in logical pixels.
//!
//! In each picture the window's colour must fill the rectangle the tree names, at the picture's own pixels to a logical
//! pixel. A capture that is cropped or enlarged measures a different rectangle, and the failure names the capture, the
//! scale and the factor, so a wrong composition (the IPC pictures fail) and a wrong screencopy (only the Wayland
//! captures fail) read differently. The software session runs everywhere; the GLES session runs where the machine can create
//! the renderer and says so when it cannot.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use gnoblin_client::Client;
use gnoblin_client::unix::UnixTransport;

use crate::support::frames::{CellClient, FrameRecorder};
use crate::support::native_plugin::{Gnoblin, Prefix, ctl};
use crate::support::snapshot;

use super::bundled_plugins::{FOUR, start};
use super::desktop_windows::{NO_PINGS, SCREEN, window_of};

/// The window's cell, its size in pixels, and the colour it paints.
const CELL: (i32, i32) = (6, 13);
const SIZE: (i32, i32) = (480, 300);
const GREEN: u32 = 0x0020_a060;
/// How far from the tree's rectangle an edge of the measured one may be, in the picture's own pixels: the window's shadow
/// and a blend at its edge are not the colour.
const SLACK: i32 = 2;
const WAIT: Duration = Duration::from_secs(30);

/// A rectangle as `(left, top, right, bottom)`, the right and bottom edges not part of it.
type Edges = (i32, i32, i32, i32);

/// The `config.kdl` of a session on `renderer` whose output is at `scale` and `supersample`.
fn config(renderer: &str, scale: i32, supersample: i32) -> String {
    format!(
        "{NO_PINGS}{FOUR}compositor {{\n    renderer \"{renderer}\"\n}}\noutput \"HEADLESS-1\" {{\n    scale {scale}\n    supersample {supersample}\n}}\n"
    )
}

/// A picture the test reads: its size and each pixel as `0xRRGGBB`.
struct Picture {
    width: i32,
    height: i32,
    words: Vec<u32>,
}

impl Picture {
    fn pixel(&self, x: i32, y: i32) -> Option<u32> {
        (x >= 0 && y >= 0 && x < self.width && y < self.height).then(|| self.words[(y * self.width + x) as usize])
    }

    fn from_png(bytes: &[u8]) -> Self {
        let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        let mut reader = decoder.read_info().expect("a PNG header");
        let mut data = vec![0; reader.output_buffer_size().expect("a PNG buffer size")];
        let info = reader.next_frame(&mut data).expect("a PNG frame");
        let step = match info.color_type {
            png::ColorType::Rgba => 4,
            png::ColorType::Rgb => 3,
            other => panic!("the PNG is {other:?}"),
        };
        Self {
            width: info.width as i32,
            height: info.height as i32,
            words: data
                .chunks_exact(step)
                .map(|pixel| u32::from(pixel[0]) << 16 | u32::from(pixel[1]) << 8 | u32::from(pixel[2]))
                .collect(),
        }
    }

    /// A binary PPM (`P6`), which is what `grim -t ppm` writes.
    fn from_ppm(bytes: &[u8]) -> Result<Self, String> {
        let mut fields = Vec::new();
        let mut at = 0;
        // `P6`, the width, the height and the maximum value, each ended by one white space.
        while fields.len() < 4 {
            let start = at;
            while at < bytes.len() && !bytes[at].is_ascii_whitespace() {
                at += 1;
            }
            if at >= bytes.len() {
                return Err("the PPM header ends early".to_owned());
            }
            fields.push(String::from_utf8_lossy(&bytes[start..at]).into_owned());
            at += 1;
        }
        if fields[0] != "P6" {
            return Err(format!("the picture is {:?}, not a P6 PPM", fields[0]));
        }
        let (width, height): (i32, i32) = (
            fields[1].parse().map_err(|_| "a PPM width".to_owned())?,
            fields[2].parse().map_err(|_| "a PPM height".to_owned())?,
        );
        let data = &bytes[at..];
        if data.len() < (width * height * 3) as usize {
            return Err("the PPM holds fewer pixels than its header says".to_owned());
        }
        Ok(Self {
            width,
            height,
            words: data
                .as_chunks::<3>()
                .0
                .iter()
                .take((width * height) as usize)
                .map(|pixel| u32::from(pixel[0]) << 16 | u32::from(pixel[1]) << 8 | u32::from(pixel[2]))
                .collect(),
        })
    }
}

/// Whether `word` is the window's colour, to the rounding of a blend.
fn is_green(word: u32) -> bool {
    (0..3).all(|channel| ((word >> (8 * channel)) & 0xff).abs_diff((GREEN >> (8 * channel)) & 0xff) <= 4)
}

/// The rectangle of the window's colour that holds `from`, read in a picture of `size`, or why there is none.
fn measure(size: (i32, i32), pixel: &dyn Fn(i32, i32) -> Option<u32>, from: (i32, i32)) -> Result<Edges, String> {
    if !pixel(from.0, from.1).is_some_and(is_green) {
        return Err(format!(
            "the {}x{} picture has {:06x?} where the window's middle should be ({}, {}), not its colour",
            size.0,
            size.1,
            pixel(from.0, from.1),
            from.0,
            from.1
        ));
    }
    let run = |step: (i32, i32)| {
        let (mut x, mut y) = from;
        while pixel(x + step.0, y + step.1).is_some_and(is_green) {
            x += step.0;
            y += step.1;
        }
        (x, y)
    };
    Ok((run((-1, 0)).0, run((0, -1)).1, run((1, 0)).0 + 1, run((0, 1)).1 + 1))
}

/// The edges the window has in a picture that has `per` pixels to a logical pixel and starts at logical `origin`.
fn expected(window: (f64, f64, f64, f64), origin: (i32, i32), per: i32) -> Edges {
    let (x, y, width, height) = window;
    let at = |value: f64, origin: i32| ((value - f64::from(origin)) * f64::from(per)).round() as i32;
    (
        at(x, origin.0),
        at(y, origin.1),
        at(x + width, origin.0),
        at(y + height, origin.1),
    )
}

/// What is wrong with one capture, as lines that name it.
fn judge(
    capture: &str,
    size: (i32, i32),
    want_size: (i32, i32),
    want: Edges,
    got: Result<Edges, String>,
) -> Vec<String> {
    if size != want_size {
        return vec![format!(
            "{capture}: the picture is {}x{} pixels, not {}x{}",
            size.0, size.1, want_size.0, want_size.1
        )];
    }
    match got {
        Err(why) => vec![format!("{capture}: {why}")],
        Ok(got) => {
            let close = |a: i32, b: i32| (a - b).abs() <= SLACK;
            if close(got.0, want.0) && close(got.1, want.1) && close(got.2, want.2) && close(got.3, want.3) {
                Vec::new()
            } else {
                vec![format!(
                    "{capture}: the window's colour fills {got:?} (left, top, right, bottom), the tree's rectangle is {want:?}"
                )]
            }
        }
    }
}

/// A fresh owner connection, which may capture the screen.
fn owner(ipc: &Path) -> Client<UnixTransport> {
    let transport = UnixTransport::connect(ipc).expect("the session is listening");
    let (major, minor, patch) = gnoblin_proto::IPC_VERSION;
    Client::connect(transport, gnoblin_proto::Version::new(major, minor, patch)).expect("the handshake")
}

/// A number the first screen publishes: its default, 1, is not announced.
fn screen_number(ipc: &Path, key: &str) -> f64 {
    snapshot(ipc)
        .into_iter()
        .find(|node| node.class == "screen")
        .and_then(|node| node.props.into_iter().find(|prop| prop.key == key))
        .map_or(1.0, |prop| prop.value_double)
}

/// The window of `app` once its rectangle has held for half a second, or for a second and a half at the origin, where a
/// new window sits until the window policy has placed it.
#[track_caller]
fn placed(session: &mut Gnoblin, app: &str) -> (f64, f64, f64, f64) {
    let mut held: Option<((f64, f64, f64, f64), Instant)> = None;
    let mut rect = (0.0, 0.0, 0.0, 0.0);
    session.wait_for(&format!("{app} has a rectangle that holds"), |session| {
        let Some(window) = window_of(session, app).filter(|window| window.width > 0.0) else {
            held = None;
            return false;
        };
        rect = (window.x, window.y, window.width, window.height);
        let since = match held {
            Some((before, since)) if before == rect => since,
            _ => Instant::now(),
        };
        held = Some((rect, since));
        let hold = if rect.0 == 0.0 && rect.1 == 0.0 { 1500 } else { 500 };
        since.elapsed() >= Duration::from_millis(hold)
    });
    rect
}

/// Runs `grim` with `arguments` against the session and reads the picture it writes, or says why there is none.
fn grim(session: &Gnoblin, arguments: &[&str]) -> Result<Picture, String> {
    let mut child = Command::new("grim")
        .args(["-t", "ppm"])
        .args(arguments)
        .arg("-")
        .env("WAYLAND_DISPLAY", session.wayland())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("grim did not start: {error}"))?;
    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .expect("a piped stdout")
        .read_to_end(&mut bytes)
        .map_err(|error| format!("grim's picture could not be read: {error}"))?;
    let mut why = String::new();
    child
        .stderr
        .take()
        .expect("a piped stderr")
        .read_to_string(&mut why)
        .ok();
    let status = child.wait().map_err(|error| error.to_string())?;
    if !status.success() {
        return Err(format!("grim failed ({status}): {}", why.trim()));
    }
    Picture::from_ppm(&bytes)
}

fn has_grim() -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|directory| directory.join("grim").is_file()))
}

/// Reads every capture of the session and returns what is wrong with each.
fn read_all(session: &Gnoblin, window: (f64, f64, f64, f64), scale: i32, supersample: i32) -> Vec<String> {
    let ipc = session.ipc();
    let mode = (SCREEN.0 as i32, SCREEN.1 as i32);
    let composed = (mode.0 * supersample, mode.1 * supersample);
    let effective = scale * supersample;
    let middle = |edges: Edges| ((edges.0 + edges.2) / 2, (edges.1 + edges.3) / 2);
    let mut found = Vec::new();

    // What the compositor captures itself: the composed frame and the one the display shows.
    for (name, display, size, per) in [
        ("capture.screen", false, composed, effective),
        ("capture.screen display", true, mode, scale),
    ] {
        let mut control = owner(&ipc);
        let bytes = if display {
            control.capture_screen_display()
        } else {
            control.capture_screen()
        };
        match bytes {
            Ok(bytes) => {
                let picture = Picture::from_png(&bytes);
                let want = expected(window, (0, 0), per);
                let got = measure(
                    (picture.width, picture.height),
                    &|x, y| picture.pixel(x, y),
                    middle(want),
                );
                found.extend(judge(name, (picture.width, picture.height), size, want, got));
            }
            Err(error) => found.push(format!("{name}: {error:?}")),
        }
    }

    // `wlr-screencopy` of the whole output.
    {
        let want = expected(window, (0, 0), scale);
        let from = middle(want);
        let recorder = FrameRecorder::start(&session.wayland(), move |shot| {
            let size = shot.size();
            let size = (size.0 as i32, size.1 as i32);
            (size, measure(size, &|x, y| shot.pixel(x, y), from))
        });
        let mut frames = recorder.finish();
        match frames.pop() {
            Some((size, got)) => found.extend(judge("screencopy of the output", size, mode, want, got)),
            None => found.push("screencopy of the output: no frame was copied".to_owned()),
        }
    }

    if has_grim() {
        // A screenshot tool of the whole output: its picture is the output at the scale it guesses, the mode over the
        // logical size.
        let want = expected(window, (0, 0), scale);
        match grim(session, &[]) {
            Ok(picture) => found.extend(judge(
                "grim of the output",
                (picture.width, picture.height),
                mode,
                want,
                measure(
                    (picture.width, picture.height),
                    &|x, y| picture.pixel(x, y),
                    middle(want),
                ),
            )),
            Err(why) => found.push(format!("grim of the output: {why}")),
        }
        // And of a region of logical pixels that holds the window with a margin.
        let (x, y, width, height) = (
            (window.0 as i32 - 16).max(0),
            (window.1 as i32 - 16).max(0),
            window.2 as i32 + 32,
            window.3 as i32 + 32,
        );
        let region = format!("{x},{y} {width}x{height}");
        let want = expected(window, (x, y), scale);
        match grim(session, &["-g", &region]) {
            Ok(picture) => found.extend(judge(
                "grim of a region",
                (picture.width, picture.height),
                (width * scale, height * scale),
                want,
                measure(
                    (picture.width, picture.height),
                    &|x, y| picture.pixel(x, y),
                    middle(want),
                ),
            )),
            Err(why) => found.push(format!("grim of a region ({region}): {why}")),
        }
    } else {
        println!("skipping grim: it is not installed");
    }
    found
}

/// Reads every capture until they agree with the tree, or until the patience runs out, and returns the last reading's faults.
fn settle(session: &mut Gnoblin, app: &str, scale: i32, supersample: i32) -> Vec<String> {
    let deadline = Instant::now() + WAIT;
    loop {
        let window = placed(session, app);
        let faults = read_all(session, window, scale, supersample);
        if faults.is_empty() || Instant::now() > deadline {
            return faults;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Whether the session runs the renderer it was asked for: a machine without an EGL device falls back to the software one.
fn draws_programs(ipc: &Path) -> bool {
    snapshot(ipc).iter().any(|node| {
        node.class == "seat"
            && node
                .props
                .iter()
                .any(|prop| prop.key == "effect_kinds" && prop.value_texts.iter().any(|kind| kind == "program"))
    })
}

/// Starts a session on `renderer` at `scale` and `supersample` in `config.kdl`, maps a window, reads every capture, then
/// changes the factor live and reads them again, ending where it began.
fn captures_agree_on(renderer: &str) {
    let (_prefix, mut session): (Prefix, Gnoblin) = start(&config(renderer, 2, 1));
    if renderer == "gles" && !draws_programs(&session.ipc()) {
        println!("skipping the GLES session test: the session fell back to a renderer that draws no program");
        return;
    }
    let ipc = session.ipc();
    let _window = CellClient::map(&session.wayland(), "probe", CELL, SIZE, GREEN);
    let mut faults = Vec::new();

    for (scale, supersample) in [(2, 1), (2, 2), (2, 1)] {
        let what = format!("{renderer} at scale {scale} and supersample {supersample}");
        if supersample != screen_number(&ipc, "supersample") as i32 {
            let (_, list, _) = ctl(&session, &["output", "list"]);
            let output = list
                .lines()
                .next()
                .and_then(|line| line.split('\t').next())
                .expect("an output")
                .to_owned();
            let (code, out, error) = ctl(
                &session,
                &[
                    "output",
                    "call",
                    &output,
                    "apply",
                    &format!("supersample={supersample}"),
                ],
            );
            assert_eq!(code, 0, "{what}: apply was refused: {out:?} {error:?}");
        }
        session.wait_for(&format!("{what}: the screen publishes it"), |_| {
            screen_number(&ipc, "supersample") == f64::from(supersample)
                && screen_number(&ipc, "effective_scale") == f64::from(scale * supersample)
        });
        faults.extend(
            settle(&mut session, "probe", scale, supersample)
                .into_iter()
                .map(|line| format!("{what}: {line}")),
        );
    }
    assert!(
        faults.is_empty(),
        "a capture shows the window somewhere else than the tree has it:\n{}",
        faults.join("\n")
    );
}

#[test]
fn every_capture_of_a_supersampled_output_shows_the_window_where_the_tree_has_it_on_software() {
    captures_agree_on("software");
}

#[test]
fn every_capture_of_a_supersampled_output_shows_the_window_where_the_tree_has_it_on_gles() {
    captures_agree_on("gles");
}
