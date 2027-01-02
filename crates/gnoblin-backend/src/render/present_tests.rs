//! A window's presented rectangle (`compose/present.rs`): a timed write of the window's rectangle draws the client's picture
//! stretched along the curve from where it is drawn, asks the client for the final size at once, and turns round from what is on
//! screen when a new write comes.
//!
//! Every test reads the frames the composer draws: the rectangle of the window's layer in each frame of a motion, sampled at the
//! frame clock, so what is asserted is what a renderer is handed.

use gnoblin_render::transaction::{Animation, Motion};

use super::*;

const START: Rect = Rect::new(100, 100, 100, 80);
const END: Rect = Rect::new(0, 30, 400, 300);
const WINDOW: WindowId = WindowId::new(1);

/// The length of one frame of the loop, in milliseconds.
const FRAME_MS: u32 = 16;

/// The curve every test plays: ease-out cubic, in 64 steps as the library writes it.
fn curve() -> Vec<f64> {
    (0..=64)
        .map(|step| {
            let t = f64::from(step) / 64.0;
            1.0 - (1.0 - t).powi(3)
        })
        .collect()
}

fn flat(size: Size) -> SurfaceSource {
    let pixels = [255, 0, 0, 255].repeat(size.width as usize * size.height as usize);
    let image = Image::new(size, size.width as usize * 4, pixels).expect("an image of that size");
    SurfaceSource::Snapshot(Arc::new(image))
}

fn content_of(size: Size) -> Content {
    Content {
        src: RectF::new(0.0, 0.0, f64::from(size.width), f64::from(size.height)),
        size,
        transform: Transform::Normal,
    }
}

/// A composer with an 800 by 600 output and a window at [`START`] whose client drew its size, with a plugin holding the tree.
fn composer() -> (Composer, NodeId) {
    let mut composer = Composer::new();
    composer.set_output(OutputId::new(0), Rect::new(0, 0, 800, 600));
    composer.insert_window(WINDOW, START);
    commit(&mut composer, START.size());
    frame(&mut composer);
    // The plugin holds the tree once the window is placed, as a session's does: the node stays where its write puts it.
    composer.with_scene(|scene| scene.set_holder_attached(true));
    composer.follow_placement();
    composer.begin_frame();
    composer.frame_asked(OutputId::new(0));
    composer.end_frame();
    let node = composer.window_node(WINDOW).expect("the window has a node");
    (composer, node)
}

/// The client commits a picture of `size`.
fn commit(composer: &mut Composer, size: Size) {
    // A commit of a new size keeps the picture shown for the dissolve first, as `commit_window` does.
    composer.keep_for_dissolve(WINDOW, size);
    composer.set_window_content(WINDOW, Some(content_of(size)));
    composer.set_window_source(WINDOW, Some(flat(size)));
}

fn frame(composer: &mut Composer) {
    composer.begin_frame();
    composer.end_frame();
}

/// Draws one frame `ms` milliseconds on and answers the rectangles of the window's layers, bottom first.
fn drawn(composer: &mut Composer, ms: u32) -> Vec<Rect> {
    composer.advance_motion(ms);
    // The loop draws only what changed; the test reads the whole output's layers every frame.
    composer.damage_output(OutputId::new(0));
    composer.begin_frame();
    let mut frame = OutputFrame::new();
    composer.compose(OutputId::new(0), &mut frame);
    composer.end_frame();
    frame
        .layers()
        .iter()
        .filter_map(|layer| match layer {
            Layer::Surface(surface) => Some(surface.dst),
            _ => None,
        })
        .collect()
}

/// The rectangle of the window's only layer in the frame `ms` milliseconds on.
fn shown(composer: &mut Composer, ms: u32) -> Rect {
    let layers = drawn(composer, ms);
    assert_eq!(layers.len(), 1, "one picture is drawn: {layers:?}");
    layers[0]
}

/// The plugin writes the window's rectangle as a timed write over `ms` milliseconds along [`curve`].
fn play(composer: &mut Composer, node: NodeId, rect: Rect, ms: u32) {
    let numbers = [
        ("x", f64::from(rect.x)),
        ("y", f64::from(rect.y)),
        ("width", f64::from(rect.width)),
        ("height", f64::from(rect.height)),
    ];
    let motion = numbers
        .into_iter()
        .map(|(key, value)| {
            Motion::Play(Animation {
                node,
                key: key.to_owned(),
                value: TreeValue::Double(value),
                seconds: f64::from(ms) / 1000.0,
                delay: 0.0,
                group: None,
                samples: curve(),
            })
        })
        .collect();
    composer.apply_plugin_motion(motion);
}

/// How far a rectangle is along the way from `from` to `to`, by its width.
fn progress(rect: Rect, from: Rect, to: Rect) -> f64 {
    (f64::from(rect.width) - f64::from(from.width)) / (f64::from(to.width) - f64::from(from.width))
}

#[test]
fn the_client_is_asked_for_the_final_size_at_once_and_the_picture_is_drawn_stretched_along_the_curve() {
    let (mut composer, node) = composer();
    play(&mut composer, node, END, 250);
    assert_eq!(
        composer.window_node_size(WINDOW),
        Some((END.width, END.height)),
        "the client is asked for the size the motion ends at, not the one it has reached"
    );
    assert_eq!(
        composer.scene.number(node, "width"),
        Some(f64::from(END.width)),
        "the tree holds the final size from the write"
    );
    let mut samples = Vec::new();
    let mut at = 0;
    while at < 250 {
        at += FRAME_MS;
        let rect = shown(&mut composer, FRAME_MS);
        samples.push((at.min(250), rect));
    }
    // Every frame is on the curve, within a pixel of the size it names, though the client's picture is still START's size.
    for (at, rect) in &samples {
        let t = f64::from(*at) / 250.0;
        let want = f64::from(START.width) + f64::from(END.width - START.width) * (1.0 - (1.0 - t).powi(3));
        // The first step of a track that starts is capped at one frame, so the clock may trail one frame.
        let trailing =
            f64::from(START.width) + f64::from(END.width - START.width) * (1.0 - (1.0 - (t - 0.064).max(0.0)).powi(3));
        assert!(
            f64::from(rect.width) <= want.ceil() + 1.0 && f64::from(rect.width) >= trailing.floor() - 1.0,
            "at {at} ms the window is {} wide; the curve says {want:.1}",
            rect.width
        );
    }
    let widths: Vec<u32> = samples.iter().map(|(_, rect)| rect.width).collect();
    assert!(
        // The layer is placed at a fractional position and each edge rounds on its own, so a width may differ by a pixel.
        widths.windows(2).all(|pair| pair[0] <= pair[1] + 1),
        "it only grows: {widths:?}"
    );
    let last = samples.last().expect("frames").1;
    assert_eq!(last, END, "it lands on the rectangle exactly");
    let first = samples[0].1;
    assert!(
        first.width > START.width && first.width < END.width / 2,
        "the first frame has begun the motion: {first:?}"
    );
    // The motion is eased: the first quarter of the time covers more than a quarter of the way, and the last quarter less.
    let at_quarter = samples.iter().find(|(at, _)| *at >= 64).expect("a frame").1;
    assert!(
        progress(at_quarter, START, END) > 0.4,
        "ease-out starts fast: {at_quarter:?}"
    );
}

#[test]
fn a_window_whose_client_has_not_drawn_the_final_size_keeps_the_stretched_picture_until_it_does() {
    let (mut composer, node) = composer();
    play(&mut composer, node, END, 100);
    for _ in 0..10 {
        shown(&mut composer, FRAME_MS);
    }
    assert!(!composer.motion_active(), "the motion is over");
    assert_eq!(
        shown(&mut composer, FRAME_MS),
        END,
        "a slow client's old picture still fills the rectangle"
    );
    commit(&mut composer, END.size());
    composer.follow_client_size(WINDOW);
    let layers = drawn(&mut composer, FRAME_MS);
    assert_eq!(
        layers.len(),
        2,
        "the stretched picture stays under the new one while it fades in: {layers:?}"
    );
    assert!(!composer.windows[&WINDOW].presenting, "the window stops presenting");
    let mut later = layers;
    for _ in 0..9 {
        later = drawn(&mut composer, FRAME_MS);
    }
    assert_eq!(later.len(), 1, "the new picture alone once the fade has run its time");
    assert_eq!(later[0], END);
}

#[test]
fn a_commit_of_the_new_size_mid_motion_fades_in_over_the_picture_that_was_shown() {
    let (mut composer, node) = composer();
    play(&mut composer, node, END, 250);
    for _ in 0..4 {
        shown(&mut composer, FRAME_MS);
    }
    let before = drawn(&mut composer, 0);
    assert_eq!(before.len(), 1);
    commit(&mut composer, END.size());
    composer.follow_client_size(WINDOW);
    let layers = drawn(&mut composer, FRAME_MS);
    assert_eq!(
        layers.len(),
        2,
        "the old picture stays under the new one while it fades in: {layers:?}"
    );
    assert_eq!(layers[0].width, layers[1].width, "both fill the presented rectangle");
    assert!(composer.motion_active(), "the loop keeps turning for the fade");
    let mut later = Vec::new();
    for _ in 0..12 {
        later = drawn(&mut composer, FRAME_MS);
    }
    assert_eq!(later.len(), 1, "the fade ends");
    assert_eq!(later[0], END);
}

/// Starts a motion to `END`, lets it play to `at` of its way, writes the opposite motion back to [`START`] and answers the rectangles
/// of every frame, the interruption's frame among them, and the index of the first frame of the second motion.
fn interrupted(at: f64) -> (Vec<Rect>, usize, Composer) {
    let (mut composer, node) = composer();
    play(&mut composer, node, END, 250);
    let mut frames = Vec::new();
    while frames.last().map_or(0.0, |rect| progress(*rect, START, END)) < at {
        frames.push(shown(&mut composer, FRAME_MS));
    }
    let turn = frames.len();
    play(&mut composer, node, START, 250);
    for _ in 0..24 {
        frames.push(shown(&mut composer, FRAME_MS));
    }
    (frames, turn, composer)
}

#[test]
fn a_motion_turned_round_at_a_third_half_and_two_thirds_never_jumps_and_ends_where_it_was_asked() {
    for at in [0.3, 0.5, 0.7] {
        let (frames, turn, composer) = interrupted(at);
        // The largest step of the first leg is the curve's own, at its start; a jump is anything beyond one such step.
        let step = |from: Rect, to: Rect| f64::from(to.width.abs_diff(from.width));
        let leg = f64::from(END.width - START.width);
        let one_step = leg * (1.0 - (1.0 - f64::from(FRAME_MS) / 250.0).powi(3)) + 2.0;
        for (index, pair) in frames.windows(2).enumerate() {
            assert!(
                step(pair[0], pair[1]) <= one_step,
                "at {at}: frame {index} to {} jumps by {} px (a step of the curve is {one_step:.1})",
                index + 1,
                step(pair[0], pair[1])
            );
        }
        let turned = frames[turn];
        assert!(
            progress(turned, START, END) < progress(frames[turn - 1], START, END) + 0.05,
            "at {at}: the new motion starts from what was shown, not from a restart or a jump: {:?} then {turned:?}",
            frames[turn - 1]
        );
        assert_eq!(
            frames.last().copied(),
            Some(START),
            "at {at}: it ends on the rectangle of the last request"
        );
        assert!(!composer.motion_active(), "at {at}: nothing is left running");
        assert_eq!(composer.plugin_tracks_running(), 0, "at {at}: no track is queued");
    }
}

#[test]
fn with_reduced_motion_a_timed_write_of_the_rectangle_shows_the_end_rectangle_in_the_first_frame() {
    let (mut composer, node) = composer();
    composer.set_reduced_motion(true);
    play(&mut composer, node, END, 250);
    assert_eq!(composer.plugin_tracks_running(), 0, "no motion plays");
    assert!(
        !composer.motion_active(),
        "nothing is left to draw after the first frame"
    );
    assert_eq!(
        composer.window_node_size(WINDOW),
        Some((END.width, END.height)),
        "the client is asked for the end size"
    );
    assert_eq!(
        composer.scene.number(node, "width"),
        Some(f64::from(END.width)),
        "the tree holds the end size"
    );
    assert_eq!(
        shown(&mut composer, FRAME_MS),
        END,
        "the first frame shows the end rectangle: the client's old picture stretched to it, not at the new corner at its old size"
    );
    // The client draws the size: its picture replaces the stretched one at once, with no fade.
    commit(&mut composer, END.size());
    composer.follow_client_size(WINDOW);
    assert_eq!(
        drawn(&mut composer, FRAME_MS),
        vec![END],
        "one picture, and nothing fades"
    );
    assert!(
        !composer.windows[&WINDOW].presenting,
        "the window stops presenting once its client drew the size"
    );
    // The way back lands the same way.
    play(&mut composer, node, START, 250);
    assert_eq!(
        shown(&mut composer, FRAME_MS),
        START,
        "the first frame of the way back shows the first rectangle"
    );
}

#[test]
fn a_write_that_lands_on_the_size_the_client_drew_has_nothing_to_present() {
    let (mut composer, node) = composer();
    composer.set_reduced_motion(true);
    let moved = Rect::new(300, 200, START.width, START.height);
    play(&mut composer, node, moved, 250);
    assert!(
        !composer.windows[&WINDOW].presenting,
        "the client already draws the size the write lands on"
    );
    assert_eq!(shown(&mut composer, FRAME_MS), moved, "the window is where it landed");
}

#[test]
fn a_window_that_has_been_moved_by_a_plain_write_while_it_presents_stops_presenting() {
    let (mut composer, node) = composer();
    play(&mut composer, node, END, 250);
    shown(&mut composer, FRAME_MS);
    // A plain write of one size number leaves the other size number's track playing, so the window still presents.
    composer.apply_plugin_motion(vec![Motion::Settle {
        node,
        key: "width".to_owned(),
    }]);
    assert!(composer.windows[&WINDOW].presenting);
    composer.apply_plugin_motion(vec![Motion::Settle {
        node,
        key: "height".to_owned(),
    }]);
    assert!(!composer.windows[&WINDOW].presenting);
    assert_eq!(composer.plugin_tracks_running(), 2, "the position goes on");
}

#[test]
fn a_pointer_over_a_presenting_window_lands_where_the_stretched_picture_shows_it() {
    let (mut composer, node) = composer();
    play(&mut composer, node, END, 250);
    for _ in 0..16 {
        shown(&mut composer, FRAME_MS);
    }
    // The window is END wide and tall with a picture of START's size, so a point a quarter across lands a quarter across the picture.
    let landed = composer
        .window_at(
            PointF::new(f64::from(END.x) + 100.0, f64::from(END.y) + 75.0),
            &|_, _| true,
        )
        .expect("the window is under the pointer");
    assert_eq!(landed.0, WINDOW);
    assert!(
        (landed.1.x - 25.0).abs() < 1.5 && (landed.1.y - 20.0).abs() < 1.5,
        "a quarter across the 400 by 300 window is a quarter across the 100 by 80 picture: {:?}",
        landed.1
    );
}

// ---- recorded frames on every renderer --------------------------------------------------------------------------------------

use super::view_gpu_tests::OutputRenderer;

/// What a leg of a motion moves: the window's rectangle (maximise, unmaximise, snap) or its look (minimise, restore).
#[derive(Clone, Copy, Debug)]
enum Leg {
    Rect(Rect),
    Look { scale: f64, opacity: f64 },
}

impl Leg {
    /// The width of the red picture on the output once the leg has ended: the picture is [`START`] wide at rest.
    fn width(self) -> f64 {
        match self {
            Leg::Rect(rect) => f64::from(rect.width),
            Leg::Look { scale, .. } => f64::from(START.width) * scale,
        }
    }
}

/// The window at rest, and the three ways it moves away from it, each with the name the library gives it.
const AT_REST: Leg = Leg::Look {
    scale: 1.0,
    opacity: 1.0,
};
const MOTIONS: [(&str, Leg); 3] = [
    ("maximise", Leg::Rect(END)),
    ("snap", Leg::Rect(Rect::new(0, 0, 400, 600))),
    (
        "minimise",
        Leg::Look {
            scale: 0.25,
            opacity: 0.5,
        },
    ),
];
/// The row of the output the picture's width is read on: through the middle of the window in every pose of every motion.
const ROW: i32 = 140;
/// The red a pixel needs to count as the picture: the dimmest the motions draw it (half opacity) is well over it.
const RED_AT_LEAST: u8 = 40;

/// The plugin writes `leg` as timed writes over `ms` milliseconds along [`curve`]. A rectangle leg for a rectangle at rest is the
/// plugin's `x`, `y`, `width` and `height`; a look leg is its `scale` and `opacity`.
fn play_leg(composer: &mut Composer, node: NodeId, leg: Leg, ms: u32) {
    match leg {
        Leg::Rect(rect) => play(composer, node, rect, ms),
        Leg::Look { scale, opacity } => {
            let timed = |key: &str, value: TreeValue| {
                Motion::Play(Animation {
                    node,
                    key: key.to_owned(),
                    value,
                    seconds: f64::from(ms) / 1000.0,
                    delay: 0.0,
                    group: None,
                    samples: curve(),
                })
            };
            composer.apply_plugin_motion(vec![
                timed("scale", TreeValue::ListDouble(vec![scale, scale, 1.0])),
                timed("opacity", TreeValue::Double(opacity)),
            ]);
        }
    }
}

/// The resting leg of a motion: the rectangle at [`START`] for a rectangle motion, the unscaled look for a look motion.
fn rest_of(leg: Leg) -> Leg {
    match leg {
        Leg::Rect(_) => Leg::Rect(START),
        Leg::Look { .. } => AT_REST,
    }
}

/// Draws one frame `ms` milliseconds on through `renderer` and answers the width of the red picture on the output's row [`ROW`].
fn recorded(composer: &mut Composer, renderer: &mut OutputRenderer, ms: u32) -> Option<f64> {
    let output = OutputId::new(0);
    composer.advance_motion(ms);
    composer.damage_output(output);
    composer.begin_frame();
    let mut frame = OutputFrame::new();
    composer.compose(output, &mut frame);
    composer.end_frame();
    let image = renderer.picture(&frame, Scale::IDENTITY);
    let red: Vec<i32> = (0..image.size().width as i32)
        .filter(|x| {
            image
                .colour_at(*x, ROW)
                .is_some_and(|[r, g, b, _]| r >= RED_AT_LEAST && g < 60 && b < 60)
        })
        .collect();
    Some(f64::from(red.last()? - red.first()? + 1))
}

/// A composer for `renderer`, with the window at rest and the picture drawn once.
fn composer_for(renderer: &mut OutputRenderer) -> (Composer, NodeId) {
    let (mut composer, node) = composer();
    composer.set_gpu_views(renderer.gpu_views());
    composer.set_spatial_effects(gnoblin_render_software::Software::DRAWS.spatial_effects);
    recorded(&mut composer, renderer, 0);
    (composer, node)
}

/// How far a width is along the way from the rest to the end of a motion.
fn along(width: f64, from: Leg, to: Leg) -> f64 {
    (width - from.width()) / (to.width() - from.width())
}

/// The width the curve puts the picture at `ms` into a leg of [`MOTION_MS`], between `from` and `to`.
fn curve_width(from: Leg, to: Leg, ms: i64) -> f64 {
    let t = (ms as f64 / f64::from(MOTION_MS)).clamp(0.0, 1.0);
    from.width() + (to.width() - from.width()) * (1.0 - (1.0 - t).powi(3))
}

const MOTION_MS: u32 = 250;

/// The output the recorded frames are drawn on.
const OUTPUT: Size = Size::new(800, 600);

#[test]
fn every_renderer_draws_each_motion_and_its_reverse_along_the_curve() {
    for (name, mut renderer) in OutputRenderer::all(OUTPUT) {
        for (motion, far) in MOTIONS {
            let rest = rest_of(far);
            let (mut composer, node) = composer_for(&mut renderer);
            for (direction, from, to) in [("out", rest, far), ("back", far, rest)] {
                if direction == "back" {
                    // The way out has ended, and the picture has been read at its end.
                    let end = recorded(&mut composer, &mut renderer, FRAME_MS).expect("a picture");
                    assert!((end - far.width()).abs() <= 2.0, "{name} {motion}: out ended at {end}");
                }
                play_leg(&mut composer, node, to, MOTION_MS);
                let mut widths = Vec::new();
                let mut at = 0_i64;
                while at < i64::from(MOTION_MS) + 3 * i64::from(FRAME_MS) {
                    at += i64::from(FRAME_MS);
                    let width = recorded(&mut composer, &mut renderer, FRAME_MS)
                        .unwrap_or_else(|| panic!("{name} {motion} {direction}: no picture at {at} ms"));
                    // A track that starts takes its first step as at most one frame: the clock may trail one frame.
                    let (now, before) = (
                        curve_width(from, to, at),
                        curve_width(from, to, at - i64::from(FRAME_MS)),
                    );
                    let (low, high) = (now.min(before) - 3.0, now.max(before) + 3.0);
                    assert!(
                        width >= low && width <= high,
                        "{name} {motion} {direction}: at {at} ms the picture is {width} px wide; the curve says {now:.1}"
                    );
                    widths.push((at, width));
                }
                let last = widths.last().expect("frames").1;
                assert!(
                    (last - to.width()).abs() <= 2.0,
                    "{name} {motion} {direction}: it ends at {last} px, not {}",
                    to.width()
                );
                let sampled: Vec<String> = widths
                    .iter()
                    .filter(|(at, _)| at % 48 == 0)
                    .map(|(at, width)| format!("{at}ms:{width:.0}px"))
                    .collect();
                println!("FRAMES {name} {motion} {direction}: {}", sampled.join(" "));
            }
        }
    }
}

#[test]
fn every_renderer_turns_a_motion_round_at_a_third_half_and_two_thirds_without_a_jump() {
    for (name, mut renderer) in OutputRenderer::all(OUTPUT) {
        for (motion, far) in MOTIONS {
            let rest = rest_of(far);
            for at in [0.3, 0.5, 0.7] {
                let (mut composer, node) = composer_for(&mut renderer);
                play_leg(&mut composer, node, far, MOTION_MS);
                let mut frames = Vec::new();
                while frames.last().map_or(0.0, |width| along(*width, rest, far)) < at {
                    frames.push(recorded(&mut composer, &mut renderer, FRAME_MS).expect("a picture"));
                }
                let turn = frames.len();
                play_leg(&mut composer, node, rest, MOTION_MS);
                for _ in 0..24 {
                    frames.push(recorded(&mut composer, &mut renderer, FRAME_MS).expect("a picture"));
                }
                // The largest step of a leg is the curve's own at its start; a jump is anything beyond one such step.
                let leg = (far.width() - rest.width()).abs();
                let one_step = leg * (1.0 - (1.0 - f64::from(FRAME_MS) / f64::from(MOTION_MS)).powi(3)) + 3.0;
                for (index, pair) in frames.windows(2).enumerate() {
                    assert!(
                        (pair[1] - pair[0]).abs() <= one_step,
                        "{name} {motion} at {at}: frame {index} to {} jumps by {} px (a step of the curve is {one_step:.1})",
                        index + 1,
                        (pair[1] - pair[0]).abs()
                    );
                }
                assert!(
                    along(frames[turn], rest, far) < along(frames[turn - 1], rest, far) + 0.06,
                    "{name} {motion} at {at}: the new motion starts from what was shown: {} then {}",
                    frames[turn - 1],
                    frames[turn]
                );
                let last = *frames.last().expect("frames");
                assert!(
                    (last - rest.width()).abs() <= 2.0,
                    "{name} {motion} at {at}: it ends at {last} px, not {}",
                    rest.width()
                );
                assert_eq!(
                    composer.plugin_tracks_running(),
                    0,
                    "{name} {motion} at {at}: no track is queued"
                );
                let shown: Vec<String> = frames.iter().step_by(3).map(|width| format!("{width:.0}")).collect();
                println!("FRAMES {name} {motion} turned at {at}: {}", shown.join(" "));
            }
        }
    }
}

// ---- a restore from a minimise ----------------------------------------------------------------------------------------------

/// The plugin writes `key` of the node at once, as an untimed `set` does.
fn plain(composer: &mut Composer, node: NodeId, key: &str, value: TreeValue) {
    let animation = Animation {
        node,
        key: key.to_owned(),
        value,
        seconds: 1.0,
        delay: 0.0,
        group: None,
        samples: curve(),
    };
    composer
        .with_scene(|scene| gnoblin_render::transaction::land_at_once(scene, &animation))
        .unwrap_or_else(|code| panic!("a plain write of {key} is refused: {}", code.as_str()));
    composer.apply_plugin_motion(vec![Motion::Settle {
        node,
        key: key.to_owned(),
    }]);
}

/// The plugin's timed write of `key` to `value` over `ms` milliseconds along [`curve`].
fn timed(node: NodeId, key: &str, value: TreeValue, ms: u32) -> Motion {
    Motion::Play(Animation {
        node,
        key: key.to_owned(),
        value,
        seconds: f64::from(ms) / 1000.0,
        delay: 0.0,
        group: None,
        samples: curve(),
    })
}

/// The scale the window is tucked at: a quarter of its size, about a pivot at its bottom right.
const TUCKED: f64 = 0.25;
const PIVOT: f64 = 0.9;

/// The window is minimised as the library ends a minimise: its look at rest again, and the node hidden.
fn minimised(composer: &mut Composer, node: NodeId) {
    for (key, value) in [
        ("scale", TreeValue::ListDouble(vec![1.0, 1.0, 1.0])),
        ("pivot_x", TreeValue::Double(0.5)),
        ("pivot_y", TreeValue::Double(0.5)),
        ("opacity", TreeValue::Double(1.0)),
        ("visible", TreeValue::Bool(false)),
        ("minimised", TreeValue::Bool(true)),
    ] {
        plain(composer, node, key, value);
    }
}

/// The restore, in the order the library writes it (`policy/tuck.rs`): the tucked look, `minimised` false and the node shown in
/// plain writes, then the timed writes that play it back to the look at rest, applied as one transaction's motion.
fn restore(composer: &mut Composer, node: NodeId) {
    for (key, value) in [
        ("scale", TreeValue::ListDouble(vec![TUCKED, TUCKED, 1.0])),
        ("pivot_x", TreeValue::Double(PIVOT)),
        ("pivot_y", TreeValue::Double(PIVOT)),
        ("opacity", TreeValue::Double(0.0)),
        ("minimised", TreeValue::Bool(false)),
        ("visible", TreeValue::Bool(true)),
    ] {
        plain(composer, node, key, value);
    }
    composer.apply_plugin_motion(vec![
        timed(node, "scale", TreeValue::ListDouble(vec![1.0, 1.0, 1.0]), MOTION_MS),
        timed(node, "opacity", TreeValue::Double(1.0), MOTION_MS),
        timed(node, "pivot_x", TreeValue::Double(PIVOT), 60),
        timed(node, "pivot_y", TreeValue::Double(PIVOT), 60),
    ]);
}

#[test]
fn every_renderer_draws_a_restore_from_a_minimise_along_the_curve() {
    let (from, to) = (
        Leg::Look {
            scale: TUCKED,
            opacity: 0.0,
        },
        AT_REST,
    );
    for (name, mut renderer) in OutputRenderer::all(OUTPUT) {
        let (mut composer, node) = composer_for(&mut renderer);
        minimised(&mut composer, node);
        let hidden = recorded(&mut composer, &mut renderer, 3 * FRAME_MS);
        assert_eq!(hidden, None, "{name}: the minimised window is not drawn");
        restore(&mut composer, node);
        let mut widths = Vec::new();
        let mut at = 0_i64;
        while at < i64::from(MOTION_MS) + 3 * i64::from(FRAME_MS) {
            at += i64::from(FRAME_MS);
            let width = recorded(&mut composer, &mut renderer, FRAME_MS);
            // A track that starts takes its first step as at most one frame: the clock may trail one frame. The first frame is the
            // curve at nothing, and a picture at no opacity is not seen.
            let (now, before) = (
                curve_width(from, to, at),
                curve_width(from, to, at - i64::from(FRAME_MS)),
            );
            let (low, high) = (now.min(before) - 3.0, now.max(before) + 3.0);
            if let Some(width) = width {
                assert!(
                    width >= low && width <= high,
                    "{name} restore: at {at} ms the picture is {width} px wide; the curve says {now:.1}"
                );
            } else {
                assert!(at <= i64::from(FRAME_MS), "{name} restore: nothing is drawn at {at} ms");
            }
            widths.push((at, width));
        }
        let last = widths.last().and_then(|(_, width)| *width);
        assert!(
            last.is_some_and(|last| (last - to.width()).abs() <= 2.0),
            "{name} restore: it ends at {last:?} px, not {}",
            to.width()
        );
        let sampled: Vec<String> = widths
            .iter()
            .filter(|(at, _)| at % 48 == 0)
            .map(|(at, width)| {
                format!(
                    "{at}ms:{}",
                    width.map_or("none".to_owned(), |width| format!("{width:.0}px"))
                )
            })
            .collect();
        println!("FRAMES {name} restore: {}", sampled.join(" "));
    }
}

/// A client that draws its page in a subsurface and keeps its toplevel surface for what lies round the page (a browser) has the
/// page stretched with the window, as the toplevel surface is: the page fills the same share of the rectangle in every frame.
#[test]
fn a_subsurface_of_a_presenting_window_is_stretched_with_the_window() {
    let (mut composer, node) = composer();
    let page = Size::new(60, 40);
    let at = (10, 8);
    composer.set_window_surfaces(
        WINDOW,
        vec![TreeSurface {
            key: 10,
            parent: None,
            role: TreeSurfaceRole::Subsurface,
            behind: false,
            offset: Point::new(at.0, at.1),
            alpha: 1.0,
            content: content_of(page),
            source: flat(page),
            damaged: true,
            buffer_damage: None,
        }],
    );
    play(&mut composer, node, END, 250);
    let mut frames = 0;
    for _ in 0..20 {
        let layers = drawn(&mut composer, FRAME_MS);
        assert_eq!(
            layers.len(),
            2,
            "the toplevel surface and its page are drawn: {layers:?}"
        );
        let (window, shown) = (layers[0], layers[1]);
        let (across, down) = (
            f64::from(window.width) / f64::from(START.width),
            f64::from(window.height) / f64::from(START.height),
        );
        let near = |got: u32, want: f64| (f64::from(got) - want).abs() <= 1.5;
        assert!(
            near(shown.width, f64::from(page.width) * across) && near(shown.height, f64::from(page.height) * down),
            "the page is {}x{} where the window is {}x{}: it keeps its size and does not follow the window",
            shown.width,
            shown.height,
            window.width,
            window.height
        );
        assert!(
            (f64::from(shown.x - window.x) - f64::from(at.0) * across).abs() <= 1.5
                && (f64::from(shown.y - window.y) - f64::from(at.1) * down).abs() <= 1.5,
            "the page starts at {:?} of a window at {:?}",
            (shown.x, shown.y),
            (window.x, window.y)
        );
        frames += 1;
    }
    assert_eq!(frames, 20);
    // Where the motion ends the page is as large as the window's growth makes it.
    let layers = drawn(&mut composer, FRAME_MS);
    assert_eq!(layers[0], END);
    let across = f64::from(END.width) / f64::from(START.width);
    let down = f64::from(END.height) / f64::from(START.height);
    assert_eq!(
        layers[1],
        Rect::new(
            END.x + (f64::from(at.0) * across).round() as i32,
            END.y + (f64::from(at.1) * down).round() as i32,
            (f64::from(page.width) * across).round() as u32,
            (f64::from(page.height) * down).round() as u32,
        ),
        "the page lands where the window's growth puts it"
    );
}
