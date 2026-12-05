//! Example 20 (`examples/20-native-object`), run for real: the shipped binary on a headless backend serving a plugin that makes an
//! `OutputProfile` through the typed Rust API written from the catalog of `libgnoblin-std` (`gnoblin_std::objects`), edits it, reads it back,
//! adds it to the session's profiles and hears their `changed` signal from the library's turn, and calls a static function of the focus
//! policy, against the libraries the session stages.
//!
//! What it asserts is what the plugin logs about what the libraries answered, and that a chord the plugin claimed moves the profile again
//! and is heard again, so the signal reaches a closure the plugin holds and the profile outlives the call that made it.

use crate::support::native_plugin::{Gnoblin, KEY_E, Typist, std_plugins};

use super::native_std::{assert_one_core_one_std, start_std};

/// What the plugin logs, in order, and the chord that moves the profile again.
#[track_caller]
fn assert_the_profile_is_made_edited_heard_and_moved(session: &mut Gnoblin) {
    // Made from a record, its id set and read back; a new profile is in no list.
    session.wait_log("the plugin made a profile and read its properties", |line| {
        line.contains(r#"object: made the profile "example", listed false"#)
    });

    // Added by a call that answers at once.
    session.wait_log("the plugin added the profile", |line| {
        line.contains("object: the profile is listed true, the session holds 1 profile(s)")
    });

    // A function of the focus policy: two records and an enum go in, a record comes out.
    let decision = session.wait_log("the plugin asked the focus policy", |line| {
        line.contains("object: a pointer entering a window under sloppy focus")
    });
    assert!(decision.text.contains("focus true, raise false"), "{}", decision.text);

    // The library tells `changed` from its next turn, to a closure the plugin gave it.
    session.wait_log("the first change is heard", |line| {
        line.contains("object: heard changed #1")
    });
    session.wait_log("the plugin is running", |line| line.contains("object: running"));

    // The chord the plugin claimed moves the profile the plugin kept, and each change is heard.
    let mut typist = Typist::connect(&session.wayland());
    typist.super_plus(KEY_E);
    let moved = session.wait_log("the chord moved the profile", |line| {
        line.contains("object: took the profile out")
    });
    assert!(
        moved
            .text
            .contains("object: took the profile out (true) and put it back"),
        "{}",
        moved.text
    );
    let heard: u32 = moved
        .text
        .rsplit_once("heard ")
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .and_then(|count| count.parse().ok())
        .unwrap_or_else(|| panic!("the line says how many changes were heard: {}", moved.text));
    let next = heard + 1;
    session.wait_log("the move is heard", |line| {
        line.contains(&format!("object: heard changed #{next}"))
    });

    assert_one_core_one_std(session);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn example_20_a_std_plugin_makes_edits_and_hears_an_output_profile_through_the_typed_object_api() {
    let mut session = start_std(&std_plugins().object);
    assert_the_profile_is_made_edited_heard_and_moved(&mut session);
}
