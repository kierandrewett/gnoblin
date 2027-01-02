//! The plugin's blur against golden pixels, on GLES and on Vulkan: each case is one scene drawn with the plugin's program and
//! compared pixel by pixel over the window with a picture checked in under `tests/golden/`. A machine with no GLES or no
//! Vulkan prints why and skips that renderer.
//!
//! The goldens are what the blur program draws today, written from it on the renderer under test (`GNOBLIN_UPDATE_GOLDEN`):
//! they pin the program's output so a change to it shows as a failing case and, rewritten, as a diff, and the two renderers
//! are held to the same pictures within [`TOLERANCE`] (each pass writes into a picture of 8 bits a channel, so a channel
//! may round once more on one driver). They are a regression pin and a parity check, not evidence that the blur is a
//! Gaussian: `smooth.rs` measures that. The window sits within the program's pad of the output's edge, so these scenes
//! mostly exercise edge clamping; `smooth.rs` keeps its window clear of the edge.
//!
//! The masked case blurs behind a region of the window only (a client's `ext-background-effect-v1` region): its golden is
//! the whole window's blur inside the region and the unblurred backdrop outside it.
//!
//! The alpha-masked resolve (a layer surface's `blur-ignore-alpha`) has no golden of its own: over a window whose own pixels are
//! half opaque, a threshold below their alpha draws what the plain resolve draws, and one above it draws the window with no blur.
//!
//! `GNOBLIN_UPDATE_GOLDEN=gles` or `=vulkan` writes the files from the program on that renderer instead of comparing. Read
//! the diff before committing it.

use gnoblin_blur as program;

use std::path::PathBuf;
use std::time::Duration;

use gnoblin_render::{Effects, Pass, PassInput, Program, ProgramPass};
use gnoblin_render_frame::frame::{Layer, OutputFrame, Solid};
use gnoblin_render_frame::image::Image;
use gnoblin_types::{Color, Rect, Scale, Size};

use program::{Input, Settings};

/// The output the scenes are drawn on.
const SIZE: Size = Size::new(128, 96);

/// The window whose backdrop is blurred: the part of the picture a golden holds.
const WINDOW: Rect = Rect::new(32, 24, 64, 48);

/// The largest difference of a channel, in levels of 255, a pixel of the window may have from its golden.
const TOLERANCE: u8 = 4;

/// The region the masked case blurs behind, from the window's top-left: its left half, and a piece of its right half.
const REGION: [[f64; 4]; 2] = [[0.0, 0.0, 32.0, 48.0], [48.0, 30.0, 16.0, 18.0]];

/// The blur as the plugin's program; `resolve`, when given, is the source of the last pass instead of the plan's, and `second` the
/// second input of the last pass.
fn programmed(settings: &Settings, resolve: Option<&str>, second: Option<PassInput>) -> Pass {
    let plan = program::plan(settings).expect("a blur");
    let last = plan.passes.len() - 1;
    let passes = plan
        .passes
        .iter()
        .enumerate()
        .map(|(at, pass)| {
            let first = match pass.first {
                Input::Backdrop => PassInput::Backdrop,
                Input::Content => PassInput::Content,
                Input::Pass(index) => PassInput::Pass(index),
            };
            let params: Vec<f32> = pass.params.iter().map(|value| *value as f32).collect();
            let source = resolve.filter(|_| at == last).unwrap_or(pass.source.as_str());
            let second = second.filter(|_| at == last);
            ProgramPass::new(source, first, second, pass.downscale, &params)
        })
        .collect();
    Pass::Program(Program::new(passes, plan.pad as f32))
}

/// Stripes of six colours, four pixels wide, under a window of the colour `window` that carries `effect` (if any).
fn scene(effect: Option<Pass>, window: Color) -> OutputFrame {
    let mut frame = OutputFrame::new();
    frame.set_background(Color::BLACK);
    frame.push_damage(Rect::new(0, 0, SIZE.width, SIZE.height));
    let colours = [
        Color::new(1.0, 0.0, 0.0, 1.0),
        Color::new(0.0, 1.0, 0.0, 1.0),
        Color::new(0.0, 0.0, 1.0, 1.0),
        Color::new(1.0, 1.0, 1.0, 1.0),
        Color::new(1.0, 1.0, 0.0, 1.0),
        Color::new(0.1, 0.1, 0.1, 1.0),
    ];
    for (at, x) in (0..SIZE.width).step_by(4).enumerate() {
        frame.push_layer(Layer::Solid(Solid::new(
            Rect::new(x as i32, 0, 4, SIZE.height),
            colours[at % colours.len()],
        )));
    }
    // A square across the stripes, so the vertical sweeps have an edge to blur too.
    frame.push_layer(Layer::Solid(Solid::new(
        Rect::new(48, 36, 16, 16),
        Color::new(0.0, 0.0, 0.0, 1.0),
    )));
    let mut window = Solid::new(WINDOW, window);
    let mut effects = Effects::new();
    if let Some(effect) = effect {
        effects.push(effect).expect("one effect");
    }
    window.effects = effects;
    frame.push_layer(Layer::Solid(window));
    frame
}

/// One case: its golden's name, what it is, the settings, and whether the blur is masked to [`REGION`].
struct Case {
    name: &'static str,
    what: &'static str,
    settings: Settings,
    masked: bool,
}

/// The defaults, full resolution, an eighth, a grade with a tint and grain, and the defaults behind a region.
fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "defaults",
            what: "the defaults",
            settings: Settings::default(),
            masked: false,
        },
        Case {
            name: "full_resolution",
            what: "full resolution",
            settings: Settings {
                downscale: 1,
                passes: 2,
                radius: 8.0,
                ..Settings::default()
            },
            masked: false,
        },
        Case {
            name: "eighth",
            what: "an eighth, one sweep",
            settings: Settings {
                downscale: 8,
                passes: 1,
                radius: 20.0,
                ..Settings::default()
            },
            masked: false,
        },
        Case {
            name: "graded",
            what: "graded, tinted and grained",
            settings: Settings {
                saturation: 1.4,
                brightness: 0.8,
                contrast: 1.2,
                tint: [0.2, 0.4, 0.9, 0.3],
                noise: 0.6,
                ..Settings::default()
            },
            masked: false,
        },
        Case {
            name: "masked",
            what: "the defaults behind a region",
            settings: Settings::default(),
            masked: true,
        },
    ]
}

/// Whether the window's pixel at `x`, `y` of the output lies in [`REGION`].
fn in_region(x: i32, y: i32) -> bool {
    let (left, top) = (f64::from(x - WINDOW.x) + 0.5, f64::from(y - WINDOW.y) + 0.5);
    REGION
        .iter()
        .any(|[rx, ry, width, height]| left >= *rx && left < rx + width && top >= *ry && top < ry + height)
}

/// The window's pixels of `image`, row by row.
fn window_of(image: &Image) -> Vec<[u8; 4]> {
    let mut pixels = Vec::with_capacity((WINDOW.width * WINDOW.height) as usize);
    for y in WINDOW.y..WINDOW.y + WINDOW.height as i32 {
        for x in WINDOW.x..WINDOW.x + WINDOW.width as i32 {
            pixels.push(image.colour_at(x, y).expect("a pixel of the window"));
        }
    }
    pixels
}

fn golden_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("{name}.txt"))
}

/// The golden of the case `name`: one row of the window a line, one pixel a word of eight hex digits (`rrggbbaa`).
fn golden(name: &str) -> Vec<[u8; 4]> {
    let path = golden_path(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "{} cannot be read ({error}); run with GNOBLIN_UPDATE_GOLDEN=<renderer>",
            path.display()
        )
    });
    let pixels: Vec<[u8; 4]> = text
        .split_whitespace()
        .map(|word| {
            let value =
                u32::from_str_radix(word, 16).unwrap_or_else(|_| panic!("{}: {word} is not a pixel", path.display()));
            value.to_be_bytes()
        })
        .collect();
    assert_eq!(
        pixels.len(),
        (WINDOW.width * WINDOW.height) as usize,
        "{} holds a picture of another size",
        path.display()
    );
    pixels
}

fn write_golden(name: &str, pixels: &[[u8; 4]]) {
    let rows: Vec<String> = pixels
        .chunks(WINDOW.width as usize)
        .map(|row| {
            row.iter()
                .map(|[r, g, b, a]| format!("{r:02x}{g:02x}{b:02x}{a:02x}"))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    let path = golden_path(name);
    std::fs::create_dir_all(path.parent().expect("a directory")).expect("the golden directory");
    std::fs::write(&path, rows.join("\n") + "\n").expect("the golden is written");
    println!("wrote {}", path.display());
}

/// Draws every case with `draw` and checks it against its golden, or writes the golden when `GNOBLIN_UPDATE_GOLDEN` names
/// `renderer`.
fn check_all(renderer: &str, mut draw: impl FnMut(&OutputFrame) -> Image) {
    let update = std::env::var("GNOBLIN_UPDATE_GOLDEN").is_ok_and(|name| name.eq_ignore_ascii_case(renderer));
    let bare = draw(&scene(None, Color::TRANSPARENT));
    for case in cases() {
        let plan = program::plan(&case.settings).expect("a blur");
        let resolve = case.masked.then(|| program::masked_resolve(&REGION, &plan));
        let image = draw(&scene(
            Some(programmed(&case.settings, resolve.as_deref(), None)),
            Color::TRANSPARENT,
        ));
        probe(renderer, &case, &image, &bare);
        let pixels = window_of(&image);
        if update {
            write_golden(case.name, &pixels);
            continue;
        }
        let want = golden(case.name);
        let (mut worst, mut at) = (0, (0, 0));
        for (index, (got, want)) in pixels.iter().zip(&want).enumerate() {
            let difference = got.iter().zip(want).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
            if difference > worst {
                worst = difference;
                at = (
                    WINDOW.x + (index % WINDOW.width as usize) as i32,
                    WINDOW.y + (index / WINDOW.width as usize) as i32,
                );
            }
        }
        println!(
            "{renderer}, {}: the largest difference from the golden is {worst} at {at:?}",
            case.what
        );
        let index = ((at.1 - WINDOW.y) * WINDOW.width as i32 + (at.0 - WINDOW.x)) as usize;
        assert!(
            worst <= TOLERANCE,
            "{renderer}, {}: the program differs from {} by {worst} at {at:?}: {:?} against {:?}",
            case.what,
            golden_path(case.name).display(),
            pixels[index],
            want[index],
        );
    }
    check_alpha_mask(renderer, &mut draw);
}

/// The alpha-masked resolve over a window of half-opaque grey: a threshold of 0.25 draws what the plain resolve draws, one of
/// 0.75 draws the window with no blur, and the two differ (the window shows the blur in one and not in the other).
fn check_alpha_mask(renderer: &str, draw: &mut impl FnMut(&OutputFrame) -> Image) {
    let grey = Color::new(0.5, 0.5, 0.5, 0.5);
    let settings = Settings::default();
    let whole = window_of(&draw(&scene(Some(programmed(&settings, None, None)), grey)));
    let unblurred = window_of(&draw(&scene(None, grey)));
    let masked = |alpha: f64, draw: &mut dyn FnMut(&OutputFrame) -> Image| {
        let resolve = program::alpha_masked_resolve(alpha, &program::plan(&settings).expect("a blur"));
        window_of(&draw(&scene(
            Some(programmed(&settings, Some(&resolve), Some(PassInput::Content))),
            grey,
        )))
    };
    let largest = |got: &[[u8; 4]], want: &[[u8; 4]]| {
        got.iter()
            .zip(want)
            .flat_map(|(got, want)| got.iter().zip(want).map(|(a, b)| a.abs_diff(*b)))
            .max()
            .unwrap_or(0)
    };
    assert!(
        largest(&whole, &unblurred) > TOLERANCE,
        "{renderer}: the blur shows through the half-opaque window"
    );
    let below = masked(0.25, draw);
    assert!(
        largest(&below, &whole) <= TOLERANCE,
        "{renderer}: a threshold below the window's alpha draws the whole blur (largest difference {})",
        largest(&below, &whole)
    );
    let above = masked(0.75, draw);
    println!(
        "{renderer}, the alpha mask: blur against none {}, threshold 0.25 against the blur {}, threshold 0.75 against none {}",
        largest(&whole, &unblurred),
        largest(&below, &whole),
        largest(&above, &unblurred)
    );
    assert!(
        largest(&above, &unblurred) <= TOLERANCE,
        "{renderer}: a threshold above the window's alpha draws no blur (largest difference {})",
        largest(&above, &unblurred)
    );
}

/// What holds of a case's picture whatever its golden says: the window shows a blur of the stripes (at a point inside the
/// masked case's region), and a masked blur leaves the backdrop outside its region as `bare` shows it.
fn probe(renderer: &str, case: &Case, image: &Image, bare: &Image) {
    let middle = (WINDOW.x + 20, WINDOW.y + 8);
    let shown = image.colour_at(middle.0, middle.1).expect("a pixel");
    assert_ne!(
        Some(shown),
        bare.colour_at(middle.0, middle.1),
        "{renderer}, {}: the window shows the backdrop unblurred",
        case.what
    );
    // A blur of the stripes is a mix of them: no channel at either end in at least two of three.
    assert!(
        shown[..3]
            .iter()
            .filter(|channel| **channel > 8 && **channel < 247)
            .count()
            >= 2,
        "{renderer}, {}: the window shows {shown:?}, which is not a blur of the stripes",
        case.what
    );
    if case.masked {
        for y in WINDOW.y..WINDOW.y + WINDOW.height as i32 {
            for x in WINDOW.x..WINDOW.x + WINDOW.width as i32 {
                let (got, want) = (image.colour_at(x, y), bare.colour_at(x, y));
                let difference = got.zip(want).map_or(u8::MAX, |(got, want)| {
                    got.iter().zip(want).map(|(a, b)| a.abs_diff(b)).max().unwrap_or(0)
                });
                assert!(
                    in_region(x, y) || difference <= TOLERANCE,
                    "{renderer}, {}: outside the region the stripes show unblurred, but at {x},{y} {got:?} is not {want:?}",
                    case.what
                );
            }
        }
    }
}

#[test]
fn the_plugins_blur_matches_its_goldens_on_gles() {
    let mut renderer = match gnoblin_render_gles::Gles::new(SIZE) {
        Ok(renderer) => renderer,
        Err(error) => {
            println!("skipping GLES: {error}");
            return;
        }
    };
    check_all("GLES", |frame| {
        renderer.draw(frame, Scale::IDENTITY).expect("the frame");
        renderer.screenshot().expect("a readback")
    });
}

#[test]
fn the_plugins_blur_matches_its_goldens_on_vulkan() {
    use gnoblin_render_vulkan::{PipelineCacheLocation, Validation, Vulkan, VulkanError, VulkanOptions};
    let options = VulkanOptions {
        validation: Validation::Synchronized,
        pipeline_cache: PipelineCacheLocation::Off,
        ..VulkanOptions::default()
    };
    let mut renderer = match Vulkan::with_options(SIZE, &options) {
        Ok(renderer) => renderer,
        Err(error @ (VulkanError::NoLoader { .. } | VulkanError::NoDevice { .. })) => {
            println!("skipping Vulkan: {error}");
            return;
        }
        Err(error) => panic!("the Vulkan renderer could not be created: {error}"),
    };
    check_all("Vulkan", |frame| {
        // A program's pipelines are built on a worker: the frames before they are ready draw the window without it.
        for _ in 0..4000 {
            renderer.draw(frame, Scale::IDENTITY).expect("the frame");
            let report = frame.shader_timings().take();
            if !report.refused.iter().any(|(_, reason)| reason == "compiling") {
                return renderer.screenshot().expect("a readback");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the program's pipelines were not built in 20 s");
    });
}
