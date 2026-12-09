//! The bundled `safe-areas` plugin on two outputs: the `output-removed` key decides whether the windows of a monitor that goes are
//! fitted to the one that remains, and `drag` holds a drag inside while `keyboard` is a key of its own.

use std::time::Duration;

use crate::support::native_plugin::{Pointer, save_over};
use crate::support::snapshot;

use super::desktop_windows::{rect_of, titlebar_of};
use super::two_outputs::{DECLARED, LAYOUT, OUTPUT, TwoOutputs, open_on, start};

/// The `config.kdl` of the two-output session with `NESTED-2` switched off, and `extra`.
fn without_the_second(extra: &str) -> String {
    format!(
        "compositor {{\n    nested-outputs 2\n    nested-width {w}\n    nested-height {h}\n}}\n\
         output \"NESTED-1\" {{\n    position x=0 y=0\n}}\n\
         output \"NESTED-2\" {{\n    position x={w} y=0\n    enabled false\n}}\n{extra}",
        w = OUTPUT.0,
        h = OUTPUT.1
    )
}

/// Opens a window on the second output, switches that output off, and returns where the window's right side is once the session has
/// settled.
fn right_side_after_the_second_output_goes(keep_inside: &str) -> f64 {
    let extra = format!("{DECLARED}safe-areas {{\n{keep_inside}}}\n");
    let mut two: TwoOutputs = start(&extra);
    let mut pointer = Pointer::connect(&two.session.wayland(), LAYOUT);
    let _window = open_on(&mut two.session, &mut pointer, OUTPUT.0, "far");
    let (x, _, _, _) = rect_of(&two.session, "far").expect("the window");
    assert!(x >= f64::from(OUTPUT.0), "the window opened on the second output: {x}");
    // The user moves it: a window the user placed keeps its place when its monitor goes, where an untouched one is placed again by
    // its new workspace's layout.
    let mut at = None;
    two.session.wait_for("the window has a titlebar", |session| {
        at = titlebar_of(session, "far");
        at.is_some()
    });
    let (tx, ty) = at.expect("the titlebar");
    pointer.move_to(tx as u32, ty as u32);
    pointer.button(0x110, true);
    for step in 1..=5u32 {
        pointer.move_to(tx as u32 + step * 10, ty as u32 + step * 10);
        std::thread::sleep(Duration::from_millis(40));
    }
    pointer.button(0x110, false);
    std::thread::sleep(Duration::from_millis(500));
    let (moved, _, _, _) = rect_of(&two.session, "far").expect("the window");
    assert!(moved > x, "the drag moved the window: {x} to {moved}");

    save_over(
        &two.session.home().config().join("config.kdl"),
        &without_the_second(&extra),
    );
    two.session
        .wait_for("the second output is gone or switched off", |session| {
            snapshot(&session.ipc())
                .iter()
                .filter(|node| {
                    node.class == "screen"
                        && node
                            .props
                            .iter()
                            .any(|prop| prop.key == "connector" && prop.value_text == "NESTED-2")
                })
                .all(|node| node.props.iter().any(|prop| prop.key == "enabled" && !prop.value_bool))
        });
    std::thread::sleep(Duration::from_millis(1200));
    let (x, _, width, _) = rect_of(&two.session, "far").expect("the window");
    x + width
}

#[test]
fn output_removed_fits_the_windows_of_a_monitor_that_goes_and_off_leaves_them() {
    let fitted = right_side_after_the_second_output_goes("");
    assert!(
        fitted <= f64::from(OUTPUT.0),
        "output-removed true: the window moved onto the remaining output, right side at {fitted}"
    );
    let left = right_side_after_the_second_output_goes("    keep-inside {\n        output-removed false\n    }\n");
    assert!(
        left > f64::from(OUTPUT.0),
        "output-removed false: the window stayed where it was, right side at {left}"
    );
}

#[test]
fn the_drag_key_on_holds_a_drag_inside_even_with_the_keyboard_key_off() {
    let extra =
        format!("{DECLARED}safe-areas {{\n    keep-inside {{\n        drag true\n        keyboard false\n    }}\n}}\n");
    let mut two = start(&extra);
    let mut pointer = Pointer::connect(&two.session.wayland(), LAYOUT);
    let _window = open_on(&mut two.session, &mut pointer, 0, "held");
    let mut at = None;
    two.session.wait_for("the window has a titlebar", |session| {
        at = titlebar_of(session, "held");
        at.is_some()
    });
    let (x, y) = at.expect("the titlebar");
    pointer.move_to(x as u32, y as u32);
    pointer.button(0x110, true);
    // Up and out of the top of the output.
    for step in 1..=10u32 {
        pointer.move_to(x as u32 + step * 5, (y as u32).saturating_sub(step * 30));
        std::thread::sleep(Duration::from_millis(30));
    }
    pointer.button(0x110, false);
    std::thread::sleep(Duration::from_millis(400));
    let (_, top, _, _) = rect_of(&two.session, "held").expect("the window");
    assert!(top >= 0.0, "drag true: the window is held inside, content top at {top}");
}
