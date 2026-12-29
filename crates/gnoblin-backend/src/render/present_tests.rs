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
        widths.windows(2).all(|pair| pair[0] <= pair[1]),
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
        1,
        "the new picture replaces the stretched one at the same size"
    );
    assert_eq!(layers[0], END);
    assert!(!composer.windows[&WINDOW].presenting, "the window stops presenting");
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
fn a_window_that_has_been_moved_by_a_plain_write_while_it_presents_stops_presenting() {
    let (mut composer, node) = composer();
    play(&mut composer, node, END, 250);
    shown(&mut composer, FRAME_MS);
    composer.apply_plugin_motion(vec![Motion::Settle {
        node,
        key: "width".to_owned(),
    }]);
    assert!(!composer.windows[&WINDOW].presenting);
    assert_eq!(composer.plugin_tracks_running(), 3, "the other three numbers go on");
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
