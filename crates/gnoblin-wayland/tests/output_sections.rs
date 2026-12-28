//! The `output` sections of a configuration, on the real compositor: `ControlHandle::set_output_sections` against
//! virtual (headless) outputs, and against the outputs of a nested session, whose host decides their scale.
//!
//! Everything here runs the real `State`, the real frame loop and the real output engine. What it does not prove: a DRM
//! modeset on hardware, or the parsing of the document (`gnoblin-config`'s own tests do that).

use gnoblin_wayland_testkit::session;
use gnoblin_wayland_testkit::stock;
mod nested_host;

use std::time::{Duration, Instant};

use gnoblin_backend::headless::{DEFAULT_CONNECTOR, DEFAULT_MODE, HeadlessHandle};
use gnoblin_backend::nested::{Nested, NestedConfig};
use gnoblin_config::{Output, OutputPosition, OutputTransform, Outputs};
use gnoblin_output::DisplayMode;
use gnoblin_render::transaction::TreeValue;
use gnoblin_types::{NodeId, OutputId, Rect, Scale};
use gnoblin_wayland::{Config, Server};
use session::plugin::Plugin;
use session::{Handle, Session};

const WAIT: Duration = Duration::from_secs(10);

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

/// Waits until the session's rectangle for `output` is `rect`.
#[track_caller]
fn wait_rect(handle: &Handle, output: OutputId, rect: Rect) {
    until(&format!("{output:?} at {rect:?}"), || {
        (handle.windows().output_rect(output) == Some(rect)).then_some(())
    });
}

/// Checks for a while that the rectangle of `output` stays `rect`: how a refusal is told from a slow apply.
#[track_caller]
fn stays_at(handle: &Handle, output: OutputId, rect: Rect) {
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        assert_eq!(handle.windows().output_rect(output), Some(rect), "the output moved");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn plug(outputs: &HeadlessHandle, connector: &str, width: u32, height: u32, scale: Scale) {
    outputs
        .connect_output(connector, DisplayMode::new(width, height, 60_000), scale)
        .expect("a mode that covers pixels");
}

/// The `output` section of a document with these sections.
fn sections(entries: impl IntoIterator<Item = (&'static str, Output)>) -> Option<Outputs> {
    Some(Outputs {
        output: entries
            .into_iter()
            .map(|(name, section)| (name.to_owned(), section))
            .collect(),
    })
}

fn at(x: i64, y: i64) -> Option<OutputPosition> {
    Some(OutputPosition { x: Some(x), y: Some(y) })
}

#[test]
fn a_section_is_applied_to_its_output_and_goes_back_to_the_defaults_when_it_leaves_the_document() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        plug(&outputs, "Virtual-2", 640, 480, Scale::integral(1));
        let second = id_of(handle, "Virtual-2");
        let row = Rect::new(DEFAULT_MODE.width as i32, 0, 640, 480);
        wait_rect(handle, second, row);

        // A mode, a scale and a position, from the document: the output is driven at the mode, composes at the scale
        // (so its logical size is the mode divided by it) and sits where the section says.
        handle.control.set_output_sections(sections([(
            "Virtual-2",
            Output {
                mode: Some("800x600@60".to_owned()),
                scale: Some(2.0),
                position: at(0, i64::from(DEFAULT_MODE.height)),
                ..Output::default()
            },
        )]));
        wait_rect(handle, second, Rect::new(0, DEFAULT_MODE.height as i32, 400, 300));
        assert_eq!(
            handle.control.screenshot(second).expect("a picture").size().width,
            800,
            "the backend drives the mode"
        );

        // A setting the next document leaves out goes back to its default; the others stay.
        handle.control.set_output_sections(sections([(
            "Virtual-2",
            Output {
                mode: Some("800x600@60".to_owned()),
                scale: Some(2.0),
                ..Output::default()
            },
        )]));
        wait_rect(handle, second, Rect::new(DEFAULT_MODE.width as i32, 0, 400, 300));

        // The whole section leaves: the scale follows the output's default again. The mode goes back to the preferred
        // one, which for a virtual output (it lists only the mode it is in) is the mode it is in.
        handle.control.set_output_sections(None);
        wait_rect(handle, second, Rect::new(DEFAULT_MODE.width as i32, 0, 800, 600));
    });
}

#[test]
fn a_section_for_an_output_that_is_not_connected_applies_when_it_connects() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        id_of(handle, DEFAULT_CONNECTOR);
        handle.control.set_output_sections(sections([(
            "Virtual-3",
            Output {
                mode: Some("800x600@60".to_owned()),
                scale: Some(2.0),
                ..Output::default()
            },
        )]));
        plug(&outputs, "Virtual-3", 640, 480, Scale::integral(1));
        let third = id_of(handle, "Virtual-3");
        until("the parked section", || {
            handle
                .windows()
                .output_rect(third)
                .filter(|rect| rect.width == 400 && rect.height == 300)
        });
    });
}

#[test]
fn a_size_with_no_rate_is_driven_at_that_size() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        // The section is in the document before the output exists, and the output has no mode list to read the size from
        // until it is connected: the connect step resolves it.
        handle.control.set_output_sections(sections([(
            "Virtual-2",
            Output {
                mode: Some("800x600".to_owned()),
                ..Output::default()
            },
        )]));
        plug(&outputs, "Virtual-2", 640, 480, Scale::integral(1));
        let second = id_of(handle, "Virtual-2");
        until("the connect step", || {
            handle
                .windows()
                .output_rect(second)
                .filter(|rect| rect.width == 800 && rect.height == 600)
        });
    });
}

#[test]
fn outputs_that_swap_places_are_applied_as_one_transaction() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        plug(&outputs, "Virtual-2", 640, 480, Scale::integral(1));
        let first = id_of(handle, DEFAULT_CONNECTOR);
        let second = id_of(handle, "Virtual-2");
        wait_rect(handle, second, Rect::new(DEFAULT_MODE.width as i32, 0, 640, 480));

        // Each of the two placements alone overlaps the other output, so each is refused alone. Together they are a
        // layout, and the sections of one document are tried together first.
        handle.control.set_output_sections(sections([
            (
                "Virtual-2",
                Output {
                    position: at(0, 0),
                    ..Output::default()
                },
            ),
            (
                DEFAULT_CONNECTOR,
                Output {
                    position: at(640, 0),
                    ..Output::default()
                },
            ),
        ]));
        wait_rect(handle, second, Rect::new(0, 0, 640, 480));
        wait_rect(
            handle,
            first,
            Rect::new(640, 0, DEFAULT_MODE.width, DEFAULT_MODE.height),
        );
    });
}

#[test]
fn outputs_that_swap_places_still_move_together_beside_a_section_refused_alone() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        plug(&outputs, "Virtual-2", 640, 480, Scale::integral(1));
        let first = id_of(handle, DEFAULT_CONNECTOR);
        let second = id_of(handle, "Virtual-2");
        wait_rect(handle, second, Rect::new(DEFAULT_MODE.width as i32, 0, 640, 480));
        // Virtual-3 is placed below the first output, at an edge the first output still covers after the swap.
        // 640 across, so supersample 16 (10240 across) is past the renderer's limit: its section is refused alone.
        plug(&outputs, "Virtual-3", 640, 480, Scale::integral(1));
        let third = id_of(handle, "Virtual-3");
        let below = Rect::new(640, DEFAULT_MODE.height as i32, 640, 480);
        handle
            .control
            .set_output_sections(sections([("Virtual-3", placed(640, i64::from(DEFAULT_MODE.height)))]));
        wait_rect(handle, third, below);

        // Virtual-3's factor is refused whatever the other outputs do, so it is left out before the rest are tried; the
        // two placements that only fit together still move together.
        handle.control.set_output_sections(sections([
            ("Virtual-2", placed(0, 0)),
            (DEFAULT_CONNECTOR, placed(640, 0)),
            (
                "Virtual-3",
                Output {
                    position: at(640, i64::from(DEFAULT_MODE.height)),
                    ..undrivable()
                },
            ),
        ]));
        wait_rect(handle, second, Rect::new(0, 0, 640, 480));
        wait_rect(
            handle,
            first,
            Rect::new(640, 0, DEFAULT_MODE.width, DEFAULT_MODE.height),
        );
        stays_at(handle, third, below);
    });
}

#[test]
fn a_step_that_refuses_the_sections_of_many_outputs_ends_promptly() {
    const COUNT: usize = 24;
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        let names: Vec<String> = (2..2 + COUNT).map(|number| format!("Virtual-{number}")).collect();
        for name in &names {
            // 520 across: supersample 16 needs 8320, past the renderer's 8192, so every section below is refused.
            plug(&outputs, name, 520, 48, Scale::integral(1));
        }
        let ids: Vec<OutputId> = names.iter().map(|name| id_of(handle, name)).collect();
        let before: Vec<Rect> = ids
            .iter()
            .map(|&id| until("the output's place", || handle.windows().output_rect(id)))
            .collect();

        // Every section is refused alone (a factor no output can be driven at), so every group of them is refused too: a
        // search through the groups would try all 2^24 of them on the loop's thread.
        let undrivable_everywhere = Outputs {
            output: names.iter().map(|name| (name.clone(), undrivable())).collect(),
        };
        let bound = Duration::from_secs(5);
        let started = Instant::now();
        handle.control.set_output_sections(Some(undrivable_everywhere));
        // The loop answers the first sync no earlier than the turn that takes the request, and the second after it.
        let mut answered = 0;
        while answered < 2 {
            if handle.control.sync() {
                answered += 1;
            }
            assert!(
                started.elapsed() < bound,
                "the loop was still busy after {:?} with {COUNT} refused sections",
                started.elapsed()
            );
        }
        for (id, rect) in ids.iter().zip(&before) {
            assert_eq!(
                handle.windows().output_rect(*id),
                Some(*rect),
                "a refused section moved {id:?}"
            );
        }
    });
}

#[test]
fn a_section_scale_wins_over_the_global_scale() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        plug(&outputs, "Virtual-2", 640, 480, Scale::integral(1));
        let first = id_of(handle, DEFAULT_CONNECTOR);
        let second = id_of(handle, "Virtual-2");
        wait_rect(handle, second, Rect::new(DEFAULT_MODE.width as i32, 0, 640, 480));

        // Virtual-2 names its own scale, which is the scale it has; the global scale moves the output that names none.
        handle.control.set_output_sections(sections([(
            "Virtual-2",
            Output {
                scale: Some(1.0),
                ..Output::default()
            },
        )]));
        handle.control.set_global_scale(Some(2));
        until("the global scale on the output without a section", || {
            handle
                .windows()
                .output_rect(first)
                .filter(|rect| rect.width == DEFAULT_MODE.width / 2)
        });
        let moved = handle.windows().output_rect(second).expect("the second output");
        assert_eq!(
            (moved.width, moved.height),
            (640, 480),
            "the section's scale stands: {moved:?}"
        );
    });
}

#[test]
fn a_refused_section_does_not_hold_back_the_global_scale_committed_with_it() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        plug(&outputs, "Virtual-2", 640, 480, Scale::integral(1));
        let second = id_of(handle, "Virtual-2");
        wait_rect(handle, second, Rect::new(DEFAULT_MODE.width as i32, 0, 640, 480));

        // A commit hands the loop both at once. The section is refused whole (supersample 16 is past the renderer's limit
        // on 640x480), so it changed nothing and pins nothing: the output follows the global scale.
        handle.control.set_output_sections(sections([(
            "Virtual-2",
            Output {
                scale: Some(1.5),
                ..undrivable()
            },
        )]));
        handle.control.set_global_scale(Some(2));
        wait_rect(handle, second, Rect::new(DEFAULT_MODE.width as i32 / 2, 0, 320, 240));
    });
}

#[test]
fn a_section_with_a_rotation_turns_its_output_and_one_without_turns_it_back() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        plug(&outputs, "Virtual-2", 640, 480, Scale::integral(1));
        let second = id_of(handle, "Virtual-2");
        let row = Rect::new(DEFAULT_MODE.width as i32, 0, 640, 480);
        wait_rect(handle, second, row);

        // A quarter turn swaps the output's axes: 640x480 at scale 2 is 240 wide and 320 tall.
        handle.control.set_output_sections(sections([(
            "Virtual-2",
            Output {
                scale: Some(2.0),
                transform: Some(OutputTransform::Rotate90),
                ..Output::default()
            },
        )]));
        wait_rect(handle, second, Rect::new(DEFAULT_MODE.width as i32, 0, 240, 320));

        // The next document is measured from what the output has, so the same section turned back applies.
        handle.control.set_output_sections(sections([(
            "Virtual-2",
            Output {
                scale: Some(2.0),
                transform: Some(OutputTransform::Normal),
                ..Output::default()
            },
        )]));
        wait_rect(handle, second, Rect::new(DEFAULT_MODE.width as i32, 0, 320, 240));
    });
}

#[test]
fn an_output_the_document_never_named_keeps_what_a_person_set() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        plug(&outputs, "Virtual-2", 640, 480, Scale::integral(1));
        let second = id_of(handle, "Virtual-2");
        wait_rect(handle, second, Rect::new(DEFAULT_MODE.width as i32, 0, 640, 480));
        let applied = handle
            .control
            .output_apply(second, "scale=2")
            .expect("the loop answers");
        assert_eq!(applied, Ok(()));
        wait_rect(handle, second, Rect::new(DEFAULT_MODE.width as i32, 0, 320, 240));

        // A document that names another connector, and then one with no sections at all, leave Virtual-2 alone.
        handle
            .control
            .set_output_sections(sections([("Virtual-9", Output::default())]));
        handle.control.set_output_sections(None);
        stays_at(handle, second, Rect::new(DEFAULT_MODE.width as i32, 0, 320, 240));
    });
}

/// What the `output` object of `connector` says of its signal: whether it is driven in HDR10, and why the section's ask
/// was refused.
fn hdr_of(handle: &Handle, connector: &str) -> Option<(bool, Option<String>)> {
    handle
        .windows()
        .output_details()
        .iter()
        .find(|output| output.name == connector)
        .map(|output| (output.hdr, output.hdr_refused.clone()))
}

fn hdr_section(sdr_white_nits: Option<i64>) -> Option<Outputs> {
    sections([(
        DEFAULT_CONNECTOR,
        Output {
            hdr: Some(true),
            sdr_white_nits,
            ..Output::default()
        },
    )])
}

#[test]
fn hdr_is_refused_by_name_on_an_output_drawn_in_software() {
    let (session, _outputs) = Session::start_detached();
    session.run(move |handle| {
        id_of(handle, DEFAULT_CONNECTOR);
        handle.control.set_output_sections(hdr_section(None));
        let reason = until("the HDR refusal on the output object", || {
            hdr_of(handle, DEFAULT_CONNECTOR).and_then(|(_, refused)| refused)
        });
        assert!(reason.contains("drawn in software"), "{reason}");
        assert_eq!(
            hdr_of(handle, DEFAULT_CONNECTOR).map(|(hdr, _)| hdr),
            Some(false),
            "the output stays SDR"
        );

        // The section leaves the document: SDR is what the output is driven in, so nothing is refused any more.
        handle.control.set_output_sections(None);
        until("the refusal cleared", || {
            (hdr_of(handle, DEFAULT_CONNECTOR) == Some((false, None))).then_some(())
        });
    });
}

#[test]
fn hdr_is_driven_on_a_gpu_output_and_goes_back_to_sdr_when_the_section_says_so() {
    use gnoblin_backend::headless::{Headless, HeadlessConfig};

    let backend = match Headless::with_config(HeadlessConfig::gles()) {
        Ok(backend) => backend,
        Err(error) => {
            println!("SKIPPED: no GLES context on this machine: {error}");
            return;
        }
    };
    Session::start_with_backend(Box::new(backend)).run(move |handle| {
        let output = id_of(handle, DEFAULT_CONNECTOR);
        handle.control.set_output_sections(hdr_section(Some(250)));
        until("the output in HDR10", || {
            (hdr_of(handle, DEFAULT_CONNECTOR) == Some((true, None))).then_some(())
        });
        // An HDR output is still drawn, and a capture of it is the SDR picture.
        assert!(
            handle.control.screenshot(output).is_some(),
            "an HDR frame is drawn and captured"
        );

        // `hdr false` is SDR, and so is a section with no `hdr`.
        handle.control.set_output_sections(sections([(
            DEFAULT_CONNECTOR,
            Output {
                hdr: Some(false),
                sdr_white_nits: Some(250),
                ..Output::default()
            },
        )]));
        until("the output back in SDR", || {
            (hdr_of(handle, DEFAULT_CONNECTOR) == Some((false, None))).then_some(())
        });
        handle.control.set_output_sections(hdr_section(None));
        until("the output in HDR10 again", || {
            (hdr_of(handle, DEFAULT_CONNECTOR) == Some((true, None))).then_some(())
        });
        handle
            .control
            .set_output_sections(sections([(DEFAULT_CONNECTOR, Output::default())]));
        until("the output in SDR without `hdr`", || {
            (hdr_of(handle, DEFAULT_CONNECTOR) == Some((false, None))).then_some(())
        });
    });
}

/// Hands the loop a document's global scale and its `output` sections, as a commit does: in one request.
fn commit(handle: &Handle, scale: Option<u32>, sections: Option<Outputs>) {
    handle.control.set_monitors(scale, sections);
}

/// Waits until the loop has taken the request of the last [`commit`]. The loop takes a request at the start of a turn
/// and the backend's plugs in the middle of it, so a monitor plugged in right after a commit can meet a turn that began
/// before it: the monitor connects first, and the section is applied to a connected output instead of waiting for the
/// connect. The loop answers the first sync no earlier than the turn that takes the request, and the second after it. A sync
/// the loop does not answer within its own limit (a turn that long, on a busy machine) is asked again until `WAIT` is over.
#[track_caller]
fn commit_taken(handle: &Handle) {
    let deadline = Instant::now() + WAIT;
    let mut answered = 0;
    while answered < 2 {
        if handle.control.sync() {
            answered += 1;
        }
        assert!(
            Instant::now() < deadline,
            "the loop took no commit in {WAIT:?} ({answered} syncs answered)"
        );
    }
}

fn placed(x: i64, y: i64) -> Output {
    Output {
        position: at(x, y),
        ..Output::default()
    }
}

#[test]
fn positions_written_for_a_larger_global_scale_apply_with_it() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        let (width, height) = (DEFAULT_MODE.width, DEFAULT_MODE.height);
        plug(&outputs, "Virtual-2", width, height, Scale::integral(1));
        let first = id_of(handle, DEFAULT_CONNECTOR);
        let second = id_of(handle, "Virtual-2");
        wait_rect(handle, second, Rect::new(width as i32, 0, width, height));

        // At scale 2 each output is half as wide, so Virtual-2 at 0 and the first output at half the width touch; at the
        // scale the outputs have before the commit they would overlap.
        let half = width / 2;
        commit(
            handle,
            Some(2),
            sections([
                ("Virtual-2", placed(0, 0)),
                (DEFAULT_CONNECTOR, placed(i64::from(half), 0)),
            ]),
        );
        wait_rect(handle, second, Rect::new(0, 0, half, height / 2));
        wait_rect(handle, first, Rect::new(half as i32, 0, half, height / 2));
    });
}

#[test]
fn positions_written_for_a_smaller_global_scale_apply_with_it() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        let (width, height) = (DEFAULT_MODE.width, DEFAULT_MODE.height);
        plug(&outputs, "Virtual-2", width, height, Scale::integral(1));
        let first = id_of(handle, DEFAULT_CONNECTOR);
        let second = id_of(handle, "Virtual-2");
        let half = width / 2;
        commit(
            handle,
            Some(2),
            sections([
                ("Virtual-2", placed(0, 0)),
                (DEFAULT_CONNECTOR, placed(i64::from(half), 0)),
            ]),
        );
        wait_rect(handle, second, Rect::new(0, 0, half, height / 2));

        // Back to scale 1, with the outputs swapped and placed for that scale.
        commit(
            handle,
            None,
            sections([
                (DEFAULT_CONNECTOR, placed(0, 0)),
                ("Virtual-2", placed(i64::from(width), 0)),
            ]),
        );
        wait_rect(handle, first, Rect::new(0, 0, width, height));
        wait_rect(handle, second, Rect::new(width as i32, 0, width, height));
    });
}

#[test]
fn a_scale_set_with_output_apply_stands_when_the_global_scale_moves_alone() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        plug(&outputs, "Virtual-2", 640, 480, Scale::integral(1));
        let first = id_of(handle, DEFAULT_CONNECTOR);
        let second = id_of(handle, "Virtual-2");
        wait_rect(handle, second, Rect::new(DEFAULT_MODE.width as i32, 0, 640, 480));
        // A person gives Virtual-2 a scale of its own, the one it has.
        let applied = handle
            .control
            .output_apply(second, "scale=1")
            .expect("the loop answers");
        assert_eq!(applied, Ok(()));

        // The global scale moves the output with no scale of its own and leaves Virtual-2's, so the profile's arrangement
        // still resolves and is not replaced by the default row at the wrong scale.
        commit(handle, Some(2), None);
        let half = DEFAULT_MODE.width / 2;
        wait_rect(handle, first, Rect::new(0, 0, half, DEFAULT_MODE.height / 2));
        wait_rect(handle, second, Rect::new(half as i32, 0, 640, 480));
        stays_at(handle, second, Rect::new(half as i32, 0, 640, 480));
    });
}

#[test]
fn a_scale_set_with_output_apply_stands_when_a_document_moves_the_global_scale_with_its_sections() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        plug(&outputs, "Virtual-2", 640, 480, Scale::integral(1));
        let first = id_of(handle, DEFAULT_CONNECTOR);
        let second = id_of(handle, "Virtual-2");
        wait_rect(handle, second, Rect::new(DEFAULT_MODE.width as i32, 0, 640, 480));
        let applied = handle
            .control
            .output_apply(second, "scale=1")
            .expect("the loop answers");
        assert_eq!(applied, Ok(()));

        // One transaction moves the global scale and applies the section: Virtual-2 is not among the outputs that follow,
        // so its profile's scale is no reason to refuse the transaction.
        commit(handle, Some(2), sections([(DEFAULT_CONNECTOR, placed(0, 0))]));
        let half = DEFAULT_MODE.width / 2;
        wait_rect(handle, first, Rect::new(0, 0, half, DEFAULT_MODE.height / 2));
        wait_rect(handle, second, Rect::new(half as i32, 0, 640, 480));
        stays_at(handle, second, Rect::new(half as i32, 0, 640, 480));
    });
}

#[test]
fn a_bad_section_does_not_drop_a_section_placed_against_another_sections_new_scale() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        let first = id_of(handle, DEFAULT_CONNECTOR);
        // Connected in this order, so Virtual-3's place in the row is to the right of the first output.
        plug(&outputs, "Virtual-3", 640, 480, Scale::integral(1));
        let third = id_of(handle, "Virtual-3");
        plug(&outputs, "Virtual-2", 960, 720, Scale::integral(1));
        let second = id_of(handle, "Virtual-2");
        let width = DEFAULT_MODE.width;
        commit(
            handle,
            None,
            sections([("Virtual-2", placed(0, 0)), (DEFAULT_CONNECTOR, placed(960, 0))]),
        );
        wait_rect(handle, first, Rect::new(960, 0, width, DEFAULT_MODE.height));

        // Virtual-2 takes a scale of its own and the first output, which follows the global scale, moves in against its new
        // edge. Virtual-3's section is refused (a factor past the renderer's limit), which refuses the transaction of all
        // three; the two that fit together still apply together. The first output sorts before Virtual-2, so alone it
        // would be checked against Virtual-2 at the scale it has now and be refused.
        commit(
            handle,
            Some(2),
            sections([
                (
                    "Virtual-2",
                    Output {
                        scale: Some(1.5),
                        position: at(0, 0),
                        ..Output::default()
                    },
                ),
                (DEFAULT_CONNECTOR, placed(640, 0)),
                ("Virtual-3", undrivable()),
            ]),
        );
        let half = width / 2;
        wait_rect(handle, second, Rect::new(0, 0, 640, 480));
        wait_rect(handle, first, Rect::new(640, 0, half, DEFAULT_MODE.height / 2));
        wait_rect(handle, third, Rect::new(640 + half as i32, 0, 320, 240));
    });
}

#[test]
fn of_two_sections_that_only_conflict_with_each_other_the_earlier_connectors_applies() {
    let (session, outputs) = Session::start_detached();
    let events = gnoblin_log::event::capture::logged(move || {
        session.run(move |handle| {
            plug(&outputs, "Virtual-2", 640, 480, Scale::integral(1));
            let second = id_of(handle, "Virtual-2");
            plug(&outputs, "Virtual-3", 320, 240, Scale::integral(1));
            let third = id_of(handle, "Virtual-3");
            let width = DEFAULT_MODE.width as i32;
            // Virtual-2 to the right of the first output and Virtual-3 below Virtual-2, against both.
            commit(
                handle,
                None,
                sections([
                    ("Virtual-2", placed(i64::from(width), 0)),
                    ("Virtual-3", placed(i64::from(width), 480)),
                ]),
            );
            let kept = Rect::new(width, 480, 320, 240);
            wait_rect(handle, third, kept);

            // Each alone fits below the first output; together they overlap there. The fallback takes the sections in
            // connector order and keeps each that fits beside those kept before it: Virtual-2's.
            let below = i64::from(DEFAULT_MODE.height);
            commit(
                handle,
                None,
                sections([("Virtual-2", placed(0, below)), ("Virtual-3", placed(0, below))]),
            );
            wait_rect(handle, second, Rect::new(0, DEFAULT_MODE.height as i32, 640, 480));
            stays_at(handle, third, kept);
        });
    });
    let refusals: Vec<String> = events
        .iter()
        .filter(|event| {
            event
                .message
                .starts_with("the configuration's output section was refused")
        })
        .flat_map(|event| {
            event
                .fields
                .iter()
                .filter(|(name, _)| name == "connector")
                .map(|(_, value)| value.clone())
        })
        .collect();
    assert_eq!(refusals, ["Virtual-3"], "only the later section is logged as left out");
}

/// A section no output 520 pixels or more across can take: supersample 16 needs a surface past the renderer's 8192
/// pixel edge (10240x7680 on a 640x480 output), so a transaction refuses it as that output's own and a connect cannot
/// drive it.
fn undrivable() -> Output {
    Output {
        supersample: Some(16),
        ..Output::default()
    }
}

/// Commits the undrivable section while Virtual-2 is unplugged, then plugs Virtual-2 (640x480) and Virtual-3 (320x240).
fn park_undrivable(handle: &Handle, outputs: &HeadlessHandle) -> (OutputId, OutputId) {
    id_of(handle, DEFAULT_CONNECTOR);
    commit(handle, None, sections([("Virtual-2", undrivable())]));
    commit_taken(handle);
    plug(outputs, "Virtual-2", 640, 480, Scale::integral(1));
    let second = id_of(handle, "Virtual-2");
    wait_rect(handle, second, Rect::new(DEFAULT_MODE.width as i32, 0, 640, 480));
    plug(outputs, "Virtual-3", 320, 240, Scale::integral(1));
    let third = id_of(handle, "Virtual-3");
    (second, third)
}

#[test]
fn a_parked_setting_its_output_cannot_take_holds_back_no_other_section() {
    let (session, outputs) = Session::start_detached();
    let events = gnoblin_log::event::capture::logged(move || {
        session.run(move |handle| {
            let (second, third) = park_undrivable(handle, &outputs);
            assert_eq!(
                handle
                    .windows()
                    .output_details()
                    .iter()
                    .find(|output| output.id == second)
                    .map(|output| output.supersample),
                Some(Scale::IDENTITY),
                "the connect could not drive the parked factor"
            );

            // A later save that keeps Virtual-2's section and places Virtual-3: Virtual-2's parked factor is no part of
            // it, so Virtual-3 moves.
            commit(
                handle,
                None,
                sections([
                    ("Virtual-2", undrivable()),
                    ("Virtual-3", placed(0, i64::from(DEFAULT_MODE.height))),
                ]),
            );
            wait_rect(handle, third, Rect::new(0, DEFAULT_MODE.height as i32, 320, 240));
        });
    });
    let dropped: Vec<String> = events
        .iter()
        .filter(|event| {
            event
                .message
                .starts_with("a stored output setting could not be restored")
        })
        .flat_map(|event| event.fields.iter().map(|(name, value)| format!("{name}={value}")))
        .collect();
    assert!(
        dropped.iter().any(|field| field == "connector=Virtual-2")
            && dropped.iter().any(|field| field == "dropped=supersample"),
        "the connect logs the factor it dropped: {dropped:?}"
    );
}

#[test]
fn correcting_an_undrivable_parked_setting_in_the_same_save_as_another_section_applies_both() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        let (second, third) = park_undrivable(handle, &outputs);

        // One save corrects Virtual-2, places Virtual-3 and asks the first output for a factor past the renderer's
        // limit. That factor is refused, which refuses the transaction of all three; the other two still apply.
        commit(
            handle,
            None,
            sections([
                (
                    "Virtual-2",
                    Output {
                        supersample: Some(2),
                        ..Output::default()
                    },
                ),
                ("Virtual-3", placed(0, i64::from(DEFAULT_MODE.height))),
                (DEFAULT_CONNECTOR, undrivable()),
            ]),
        );
        wait_rect(handle, third, Rect::new(0, DEFAULT_MODE.height as i32, 320, 240));
        until("Virtual-2 supersampled twice", || {
            handle
                .windows()
                .output_details()
                .iter()
                .any(|output| output.id == second && output.supersample == Scale::integral(2))
                .then_some(())
        });
    });
}

/// The supersample factor the session composes `output` at, while it presents on it.
fn supersample_of(handle: &Handle, output: OutputId) -> Option<Scale> {
    handle
        .windows()
        .output_details()
        .iter()
        .find(|details| details.id == output)
        .map(|details| details.supersample)
}

/// Unplugs `output` and waits until the session no longer presents on it.
fn unplug(handle: &Handle, outputs: &HeadlessHandle, output: OutputId) {
    outputs.disconnect_output(output);
    until(&format!("{output:?} unplugged"), || {
        handle
            .windows()
            .output_details()
            .iter()
            .all(|details| details.id != output)
            .then_some(())
    });
}

#[test]
fn a_parked_setting_dropped_at_connect_reaches_the_next_monitor_that_can_take_it() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        let (second, _) = park_undrivable(handle, &outputs);
        assert_eq!(
            supersample_of(handle, second),
            Some(Scale::IDENTITY),
            "the 640x480 monitor could not take the factor"
        );

        // A 320x240 monitor on the same connector: 5120x3840 is within the limit, so the section reaches it.
        unplug(handle, &outputs, second);
        plug(&outputs, "Virtual-2", 320, 240, Scale::integral(1));
        let next = id_of(handle, "Virtual-2");
        until("the next monitor supersampled sixteen times", || {
            (supersample_of(handle, next) == Some(Scale::integral(16))).then_some(())
        });
    });
}

#[test]
fn saving_the_same_document_again_applies_a_section_its_connect_could_not() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        let (second, _) = park_undrivable(handle, &outputs);
        assert_eq!(supersample_of(handle, second), Some(Scale::IDENTITY));

        // A person drives the output at a mode the factor fits, then the unchanged document is saved again.
        let applied = handle
            .control
            .output_apply(second, "mode=320x240@60")
            .expect("the loop answers");
        assert_eq!(applied, Ok(()));
        until("Virtual-2 at 320x240", || {
            handle
                .windows()
                .output_rect(second)
                .filter(|rect| rect.width == 320 && rect.height == 240)
        });
        commit(handle, None, sections([("Virtual-2", undrivable())]));
        until("Virtual-2 supersampled sixteen times", || {
            (supersample_of(handle, second) == Some(Scale::integral(16))).then_some(())
        });
    });
}

#[test]
fn a_section_applied_to_one_monitor_reaches_the_next_monitor_on_its_connector() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        id_of(handle, DEFAULT_CONNECTOR);
        let mode = DisplayMode::new(640, 480, 60_000);
        outputs
            .connect_identified_output("Virtual-2", mode, Scale::integral(1), "AAA:1:1")
            .expect("a mode that covers pixels");
        let first = id_of(handle, "Virtual-2");
        wait_rect(handle, first, Rect::new(DEFAULT_MODE.width as i32, 0, 640, 480));

        // The section is applied while monitor A is on Virtual-2, so its profile is bound to A.
        commit(
            handle,
            None,
            sections([(
                "Virtual-2",
                Output {
                    scale: Some(2.0),
                    ..Output::default()
                },
            )]),
        );
        wait_rect(handle, first, Rect::new(DEFAULT_MODE.width as i32, 0, 320, 240));

        // Monitor B takes A's place: A's profile does not match it, and the section still does.
        unplug(handle, &outputs, first);
        outputs
            .connect_identified_output("Virtual-2", mode, Scale::integral(1), "BBB:2:2")
            .expect("a mode that covers pixels");
        let second = id_of(handle, "Virtual-2");
        wait_rect(handle, second, Rect::new(DEFAULT_MODE.width as i32, 0, 320, 240));
    });
}

/// Plugs the 640x480 monitor that reports `identity` into Virtual-2.
fn plug_monitor(outputs: &HeadlessHandle, identity: &str) {
    outputs
        .connect_identified_output(
            "Virtual-2",
            DisplayMode::new(640, 480, 60_000),
            Scale::integral(1),
            identity,
        )
        .expect("a mode that covers pixels");
}

/// Waits until the session presents on Virtual-2, then checks for a while that it composes it at its mode: how a factor
/// a stored profile brings back is told from one that is slow to arrive.
#[track_caller]
fn stays_unsupersampled(handle: &Handle) {
    let output = id_of(handle, "Virtual-2");
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        assert_eq!(
            supersample_of(handle, output),
            Some(Scale::IDENTITY),
            "the factor the document no longer names came back"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Plugs monitor A into Virtual-2 and gives it `supersample 2` from the document, then swaps it for monitor B, which
/// takes the section as well: each has a profile that holds the factor. Returns B's output.
fn supersample_two_monitors(handle: &Handle, outputs: &HeadlessHandle) -> OutputId {
    id_of(handle, DEFAULT_CONNECTOR);
    plug_monitor(outputs, "AAA:1:1");
    let first = id_of(handle, "Virtual-2");
    commit(
        handle,
        None,
        sections([(
            "Virtual-2",
            Output {
                supersample: Some(2),
                ..Output::default()
            },
        )]),
    );
    until("monitor A supersampled twice", || {
        (supersample_of(handle, first) == Some(Scale::integral(2))).then_some(())
    });
    unplug(handle, outputs, first);
    plug_monitor(outputs, "BBB:2:2");
    let second = id_of(handle, "Virtual-2");
    until("monitor B supersampled twice", || {
        (supersample_of(handle, second) == Some(Scale::integral(2))).then_some(())
    });
    second
}

#[test]
fn a_setting_deleted_from_a_section_does_not_come_back_with_an_earlier_monitor() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        let second = supersample_two_monitors(handle, &outputs);

        // The section leaves the document while B is on the connector.
        commit(handle, None, None);
        until("monitor B composed at its mode", || {
            (supersample_of(handle, second) == Some(Scale::IDENTITY)).then_some(())
        });

        // A comes back: the document has not named the factor since it was deleted.
        unplug(handle, &outputs, second);
        plug_monitor(&outputs, "AAA:1:1");
        stays_unsupersampled(handle);
    });
}

#[test]
fn a_setting_deleted_while_its_connector_is_unplugged_comes_back_with_no_monitor() {
    let (session, outputs) = Session::start_detached();
    session.run(move |handle| {
        let second = supersample_two_monitors(handle, &outputs);

        // The section leaves the document while nothing is on the connector.
        unplug(handle, &outputs, second);
        commit(handle, None, None);
        commit_taken(handle);

        for identity in ["BBB:2:2", "AAA:1:1"] {
            plug_monitor(&outputs, identity);
            stays_unsupersampled(handle);
            let output = id_of(handle, "Virtual-2");
            unplug(handle, &outputs, output);
        }
    });
}

/// The screen node announced after the first `after` for the monitor that reports `identity`.
#[track_caller]
fn screen_of(plugin: &Plugin, identity: &str, after: usize) -> NodeId {
    until(&format!("a screen node for {identity}"), || {
        plugin
            .screen_nodes()
            .into_iter()
            .skip(after)
            .find(|node| plugin.published(*node, "identity") == Some(TreeValue::Text(identity.to_owned())))
    })
}

#[test]
fn a_monitor_a_deleted_section_turned_off_comes_back_on() {
    let (plugin, hooks) = Plugin::new();
    let (session, outputs) = Session::start_with_plugin_detached(hooks);
    session.run(move |handle| {
        plugin.attach();
        id_of(handle, DEFAULT_CONNECTOR);
        let row = Rect::new(DEFAULT_MODE.width as i32, 0, 640, 480);

        // Monitor A is turned off by the section, so its profile holds `enabled false`.
        plug_monitor(&outputs, "AAA:1:1");
        let first = id_of(handle, "Virtual-2");
        commit(
            handle,
            None,
            sections([(
                "Virtual-2",
                Output {
                    enabled: Some(false),
                    ..Output::default()
                },
            )]),
        );
        until("monitor A off", || {
            handle
                .windows()
                .output_details()
                .iter()
                .all(|details| details.id != first)
                .then_some(())
        });

        // Monitor B takes A's place and the section turns it off too.
        outputs.disconnect_output(first);
        let announced = plugin.screen_nodes().len();
        plug_monitor(&outputs, "BBB:2:2");
        let node = screen_of(&plugin, "BBB:2:2", announced);
        plugin.wait_published(node, "enabled", &TreeValue::Bool(false));

        // The section leaves the document while B is on the connector, and B comes on.
        commit(handle, None, None);
        let second = id_of(handle, "Virtual-2");
        wait_rect(handle, second, row);

        // A comes back on, and stays on.
        unplug(handle, &outputs, second);
        plug_monitor(&outputs, "AAA:1:1");
        let again = id_of(handle, "Virtual-2");
        wait_rect(handle, again, row);
        stays_at(handle, again, row);
    });
}

#[test]
fn the_global_scale_applies_to_a_nested_output_with_a_placed_section() {
    nested_host::Session::start().run(|host| {
        // The session is a compositor on a nested backend: its output follows the host's scale until the configuration
        // names one, and `monitors.global-scale` is a scale the configuration names.
        let socket = host.socket().to_path_buf();
        let (up, ready) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let directory = tempfile::tempdir().expect("a temporary directory");
            let nested = Nested::connect(&NestedConfig::new(&socket)).expect("the session connects to its host");
            let config = Config {
                socket_path: Some(directory.path().join("session-0.sock")),
                ..stock::config()
            };
            let server = Server::new(Box::new(nested), config).expect("the session starts");
            up.send((server.control(), server.observation()))
                .expect("the test is waiting");
            let _ = server.run();
        });
        let (control, observation) = ready.recv_timeout(WAIT).expect("the session came up");
        let _stop = nested_host::StopOnDrop(control.clone());
        let rect = || {
            let snapshot = observation.lock().expect("the session's observation");
            let output = snapshot
                .output_details()
                .iter()
                .find(|output| output.name == gnoblin_backend::nested::DEFAULT_CONNECTOR)?;
            snapshot.output_rect(output.id)
        };
        let before = until("the nested output's place", rect);

        // The global scale reaches the nested output, and the section's position applies at that scale: the output covers
        // half the logical pixels at scale 2.
        control.set_monitors(
            Some(2),
            sections([(gnoblin_backend::nested::DEFAULT_CONNECTOR, placed(20, 0))]),
        );
        let moved = Rect::new(20, 0, before.width / 2, before.height / 2);
        until(&format!("the nested output at {moved:?}"), || {
            (rect() == Some(moved)).then_some(())
        });
    });
}
