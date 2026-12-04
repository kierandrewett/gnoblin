//! The plus form of a chord (`Super+Return`) claimed by a Rust plugin in a real session.
//!
//! The compositor's chord parser reads `Super+Return` as it reads `<Super>Return`, and no SDK rewrites the text on the way. So the plugin below claims the chord as written, in a session that is the shipped binary on a
//! headless backend, and the proof is what a user would see: the chord typed on a virtual keyboard reaches the plugin, which starts
//! the stand-in terminal that leaves a file behind. A claim the compositor refused would leave no file.

mod support;
use support::Mapper;
use support::native_plugin::*;

/// Types the chord once the plugin holds the tree (it has seen a window) and waits for the terminal the plugin starts on it.
fn the_chord_starts_a_terminal(mut session: Gnoblin) {
    session.wait_serving();
    session.wait_log("the plugin serves in process", |line| {
        line.contains("serves in process")
    });
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("anchor", "Anchor");
    wait_for_window(&mut session, "the plugin has seen a window", "anchor", |_| true);
    assert!(session.noted("terminal").is_none());
    session.wait_log("the plugin has claimed the chord", |line| {
        line.contains("claimed Super+Return")
    });
    // A claim is a call over the tree link and takes effect when the compositor has read it: type until the plugin answers (a chord
    // typed before the claim reaches a client, which has nothing bound to it, and is lost).
    let mut typist = Typist::connect(&session.wayland());
    session.wait_for("the chord reaches the plugin and it starts the terminal", |session| {
        if session.noted("terminal").is_none() {
            typist.super_plus(KEY_ENTER);
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        session.noted("terminal").is_some()
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_rust_plugin_claims_the_plus_form_and_the_chord_reaches_it() {
    the_chord_starts_a_terminal(Gnoblin::start(Start::Compositor, &plugins().plus, &[], &[]));
}
