//! The `touchpad-gestures` plugin's block of `config.kdl`: the plugin reads each gesture (keys as children or as properties of
//! the entry), claims every one it accepts on the seat, and logs each mistake with its file and line: a second gesture of one
//! kind and finger count, a finger count out of range, a key that is not a gesture's. With `enabled false` it claims nothing.
//!
//! A session started as a process has no touchpad and no door to inject one, so what a claimed gesture does is covered where
//! samples can be injected: the compositor's delivery of a claimed swipe (`gnoblin-wayland` `protocols.rs`
//! `a_claimed_swipe_reaches_the_plugin_from_begin_to_end`, and the claim tests of `touchpad.rs`) and the plugin's match of
//! the delivered steps against a gesture's path or direction (the tests of `plugins/touchpad-gestures`).

use std::time::Duration;

use super::bundled_plugins::start;

/// How long a test waits to see that something does not happen.
const QUIET: Duration = Duration::from_millis(1500);

/// A `touchpad-gestures` block. `head` is written first in the block (`enabled false` turns the plugin off). Lines: 1
/// `touchpad-gestures {`, then `head`, then the entries; with an empty head `again` is on line 18, `nine` on 19 and `old` on 20.
fn block(head: &str) -> String {
    format!(
        "touchpad-gestures {{\n{head}    gesture \"four-up\" {{\n        gesture \"swipe\"\n        fingers 4\n        path {{\n            \
         point 1 {{\n                x 0\n                y 0\n            }}\n            point 2 {{\n                x 0\n                \
         y -0.6\n            }}\n        }}\n        command \"true\"\n    }}\n    \
         gesture \"pinch-mute\" gesture=\"pinch\" fingers=3 direction=\"in\" command=\"wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle\"\n    \
         gesture \"again\" gesture=\"pinch\" fingers=3 direction=\"out\" command=\"true\"\n    \
         gesture \"nine\" gesture=\"pinch\" fingers=9 direction=\"out\" command=\"true\"\n    \
         gesture \"old\" gesture=\"pinch\" fingers=2 direction=\"in\" command=\"true\" action=\"workspace.next\"\n}}\n"
    )
}

#[test]
fn the_plugin_claims_the_gestures_of_its_block_and_reports_each_mistake_at_its_line() {
    let (_prefix, mut session) = start(&block(""));
    session.wait_log("the two good gestures are claimed", |line| {
        line.contains("touchpad-gestures: 2 bound")
    });
    for (what, wanted) in [
        (
            "a second 3-finger pinch is left out",
            "config.kdl:18: the gesture `again` claims the same 3-finger pinch as `pinch-mute`",
        ),
        (
            "a finger count out of range is reported",
            "config.kdl:19: `fingers` is a finger count from 2 to 5, not 9",
        ),
        (
            "a key that is not a gesture's is reported",
            "config.kdl:20: `action` is no key of `gesture`",
        ),
    ] {
        session.wait_log(what, |line| line.contains(wanted));
    }
    std::thread::sleep(QUIET);
    let log = session.log_text();
    assert!(
        !log.contains("a seat gesture claim was refused"),
        "the compositor refused a claim of the plugin\n{log}"
    );
    assert!(session.exited().is_none(), "{log}");
}

#[test]
fn with_the_touchpad_gestures_plugin_off_no_gesture_of_its_block_is_claimed() {
    let (_prefix, mut session) = start(&block("    enabled false\n"));
    std::thread::sleep(QUIET);
    let log = session.log_text();
    assert!(
        !log.contains("touchpad-gestures: "),
        "the plugin ran with `enabled false`\n{log}"
    );
    assert!(session.exited().is_none(), "{log}");
}
