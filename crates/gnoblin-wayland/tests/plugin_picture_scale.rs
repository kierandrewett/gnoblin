//! A picture a plugin draws at the scale the screen node publishes (`effective_scale`) is as sharp on a supersampled output
//! as on one that is not supersampled.
//!
//! An output composed at `scale * supersample` is averaged down to its mode. A picture of one-logical-pixel squares drawn
//! at that composed scale lands on the composed frame one pixel to one pixel, so the average-down gives back exactly the
//! squares an output with no supersampling shows. A picture drawn at the user's `output_scale` is stretched by the factor
//! first, which blurs every edge of a square.
//!
//! The stand-in plugin does what a plugin does: it reads the scale from the screen node, draws a checkerboard of
//! one-logical-pixel squares at it, hands the pixels to a `buffer` node and draws again when the scale changes. The test
//! then reads the frame the display shows and compares every pixel of the node with the squares the user's scale asks
//! for. The software renderer runs everywhere; the GLES and Vulkan sessions run where the machine can create the renderer
//! (a software driver such as llvmpipe or lavapipe is enough) and say so when it cannot.

use gnoblin_wayland_testkit::session;

use std::thread;
use std::time::{Duration, Instant};

use gnoblin_backend::headless::{DEFAULT_CONNECTOR, DEFAULT_MODE, Headless, HeadlessConfig};
use gnoblin_backend::render::renderer::RendererKind;
use gnoblin_render::transaction::TreeValue;
use gnoblin_render_frame::image::Image;
use gnoblin_types::{NodeId, OutputId, Point, Size};
use session::plugin::Plugin;
use session::{Handle, Session};

/// The plugin's picture.
const PICTURE: NodeId = NodeId::new(0x7301);
/// Where the picture's node sits, in logical pixels.
const AT: (i32, i32) = (40, 30);
/// The node's size, in logical pixels.
const SIDE: (u32, u32) = (16, 12);
/// The most a channel of a shown pixel may differ from the square it should show: the rounding of a GPU's blend.
const TOLERANCE: u8 = 2;
const WAIT: Duration = Duration::from_secs(10);

const WHITE: [u8; 4] = [255, 255, 255, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];

/// Polls `check` until it holds, or fails with `what`.
#[track_caller]
fn until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "never saw {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// The id of the output with this connector, once the session presents on it.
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

/// The screen node whose published connector is `connector`.
#[track_caller]
fn node_of(plugin: &Plugin, connector: &str) -> NodeId {
    until(&format!("a screen node for {connector}"), || {
        plugin
            .screen_nodes()
            .into_iter()
            .rfind(|node| plugin.published(*node, "connector") == Some(TreeValue::Text(connector.to_owned())))
    })
}

/// A number the compositor published for `key` on `node`; a value equal to the member's default (1) is not announced.
#[track_caller]
fn number(plugin: &Plugin, node: NodeId, key: &str) -> f64 {
    match plugin.published(node, key) {
        Some(TreeValue::Double(value)) => value,
        None => 1.0,
        Some(other) => panic!("{key} is a number, not {other:?}"),
    }
}

/// The `pixels` value of a plugin that draws the squares at `scale`: the `GBUF` header with no damage, then opaque
/// premultiplied rows in which each logical pixel is a square of `scale` pixels, white where its column and row add up
/// to an even number and black where they do not.
fn squares(scale: f64) -> Vec<u8> {
    let side = |logical: u32| (f64::from(logical) * scale).ceil() as u32;
    let (width, height) = (side(SIDE.0), side(SIDE.1));
    let mut bytes: Vec<u8> = [u32::from_le_bytes(*b"GBUF"), width, height, 0]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    for y in 0..height {
        for x in 0..width {
            let (column, row) = ((f64::from(x) / scale) as u32, (f64::from(y) / scale) as u32);
            bytes.extend_from_slice(if (column + row) % 2 == 0 { &WHITE } else { &BLACK });
        }
    }
    bytes
}

/// What the frame the display shows has at the pixel `(x, y)` when the user's scale is `scale`: the square of the logical
/// pixel there.
fn square_at(x: i32, y: i32, scale: i32) -> [u8; 4] {
    let (column, row) = (x / scale - AT.0, y / scale - AT.1);
    if (column + row) % 2 == 0 { WHITE } else { BLACK }
}

/// The most a channel of any pixel of the node differs from its square, and where.
fn worst(shown: &Image, scale: i32) -> (u8, Point) {
    let mut most = (0, Point::new(AT.0 * scale, AT.1 * scale));
    for y in AT.1 * scale..(AT.1 + SIDE.1 as i32) * scale {
        for x in AT.0 * scale..(AT.0 + SIDE.0 as i32) * scale {
            let got = shown.pixel(Point::new(x, y)).expect("a pixel inside the display frame");
            let want = square_at(x, y, scale);
            let off = got
                .iter()
                .zip(want)
                .map(|(got, want)| got.abs_diff(want))
                .max()
                .unwrap_or(0);
            if off > most.0 {
                most = (off, Point::new(x, y));
            }
        }
    }
    most
}

/// Runs the plugin on `kind` at each user scale and supersample factor, and checks the squares the display shows.
fn squares_are_sharp_on(kind: RendererKind) {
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
        plugin.create(
            "buffer",
            PICTURE,
            None,
            &[
                ("x", TreeValue::Double(f64::from(AT.0))),
                ("y", TreeValue::Double(f64::from(AT.1))),
                ("width", TreeValue::Double(f64::from(SIDE.0))),
                ("height", TreeValue::Double(f64::from(SIDE.1))),
                ("label", TreeValue::Text("squares".to_owned())),
            ],
        );
        let mode = Size::new(DEFAULT_MODE.width, DEFAULT_MODE.height);

        for (scale, supersample) in [(1, 1), (1, 2), (2, 1), (2, 2)] {
            let what = format!("{} at scale {scale} and supersample {supersample}", kind.name());
            if (scale, supersample) != (1, 1) {
                plugin
                    .apply(screen, &format!("scale={scale}\nsupersample={supersample}"))
                    .unwrap_or_else(|refusal| panic!("{what}: the output refused its settings: {refusal}"));
            }
            let effective = f64::from(scale * supersample);

            // The screen publishes the scale pictures are drawn at, and the user's own scale stays readable beside it.
            until(&format!("{what}: effective_scale {effective}"), || {
                (number(&plugin, screen, "effective_scale") == effective).then_some(())
            });
            assert_eq!(number(&plugin, screen, "output_scale"), f64::from(scale), "{what}");
            assert_eq!(number(&plugin, screen, "supersample"), f64::from(supersample), "{what}");

            // The plugin draws at what the screen publishes.
            let drawn_at = number(&plugin, screen, "effective_scale");
            plugin.write(PICTURE, &[("pixels", TreeValue::Bytes(squares(drawn_at)))]);

            // The compositor tells the node the same number, so a plugin that redraws on `buffer_scale` agrees.
            until(&format!("{what}: buffer_scale {effective}"), || {
                (number(&plugin, PICTURE, "buffer_scale") == effective).then_some(())
            });

            // The display frame shows the squares of the user's scale, exactly up to the rounding of a blend.
            let deadline = Instant::now() + WAIT;
            let mut last = String::from("no frame");
            loop {
                if let Some(shown) = handle.control.screenshot_display(output)
                    && shown.size() == mode
                {
                    let (off, at) = worst(&shown, scale);
                    if off <= TOLERANCE {
                        break;
                    }
                    last = format!(
                        "pixel ({}, {}) is {:?}, the square there is {:?}: {off} off",
                        at.x,
                        at.y,
                        shown.pixel(at),
                        square_at(at.x, at.y, scale)
                    );
                }
                assert!(
                    Instant::now() < deadline,
                    "{what}: the display frame never showed sharp squares; last: {last}"
                );
                thread::sleep(Duration::from_millis(10));
            }
        }
    });
}

#[test]
fn squares_a_plugin_draws_at_the_effective_scale_stay_sharp_when_supersampled_on_software() {
    squares_are_sharp_on(RendererKind::Software);
}

#[test]
fn squares_a_plugin_draws_at_the_effective_scale_stay_sharp_when_supersampled_on_gles() {
    squares_are_sharp_on(RendererKind::Gles);
}

#[test]
fn squares_a_plugin_draws_at_the_effective_scale_stay_sharp_when_supersampled_on_vulkan() {
    squares_are_sharp_on(RendererKind::Vulkan);
}
