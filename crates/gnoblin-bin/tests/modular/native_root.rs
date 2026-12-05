//! Example 35 (`examples/35-native-root`), run for real: the shipped binary serving a plugin that uses the members of the `gnoblin` root
//! object of the core: the timers, the build identity, `find`, `motion` and the compositor's settings.
//!
//! What it asserts is what the plugin logs about what the library answered, and in a session of the user's own settings what the plugin reads
//! of them: `motion(200)` is 200 while the seat does not ask for reduced motion and 0 in a session whose accepted document asks for it
//! (`appearance.reduced-motion`, applied when the compositor starts and not only when a document is committed), and
//! `compositor.userShaders` is true until the setting is switched off. A timer that is cancelled never runs, and a filter narrows the list.
//! A Rust plugin names the kind as a type, so a kind the core does not list is a build error there and the plugin logs the kinds it can ask
//! for.

use std::path::Path;

use serde_json::json;

use crate::support::native_plugin::{Gnoblin, Home, Launch, plugins};
use crate::support::{Mapper, snapshot};

use super::shader_filter::home_with_document;

/// A session of the plugin of the example in `home`.
fn session(home: Home) -> Gnoblin {
    let launch = Launch::compositor(&[]).with_plugin(&plugins().root);
    let mut session = Gnoblin::launch(home, launch);
    session.wait_serving();
    session
}

/// The line the plugin logs when the window `title` appeared, once it has.
#[track_caller]
fn created(session: &mut Gnoblin, title: &str) -> String {
    let marker = format!("root: created {title}:");
    session
        .wait_log("the window was reported", |line| line.contains(&marker))
        .text
}

/// Everything the example's plugin does on its own, before and after windows appear, with the settings the session has.
#[track_caller]
fn the_root_answers(session: &mut Gnoblin, motion: &str, shaders: &str) {
    session.wait_log("the plugin is running", |line| line.contains("root: running"));
    let log = session.log_text();

    // The build identity is a method, and says which API the build speaks.
    assert!(
        log.lines()
            .any(|line| line.contains("root: gnoblin ") && line.contains(" speaks api ") && !line.ends_with("api ")),
        "the build identity: {log}"
    );
    // A timer set with `timers.after` runs after its time on `timers.now`, and one that was cancelled never runs.
    session.wait_log("the timer ran", |line| {
        line.contains("root: the timer fired after its time: true")
    });
    assert!(
        log.contains("root: a cancelled timer is pending: false"),
        "a cancelled timer is not pending: {log}"
    );
    assert!(
        !session.log_text().contains("a cancelled timer ran"),
        "a cancelled timer never runs: {}",
        session.log_text()
    );
    assert!(
        log.contains("root: find lists the kinds Window, Output"),
        "the kinds a Rust plugin can find: {log}"
    );

    // A window that no filter keeps, and one that the filters narrow to.
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("other", "Elsewhere");
    let first = created(session, "Elsewhere");
    assert!(
        first.contains("windows = 1, appId foot = 0, title starts with Term = 0, outputs listed = true"),
        "a filter that matches no window lists none: {first}"
    );
    mapper.map_window("foot", "Terminal");
    let second = created(session, "Terminal");
    assert!(
        second.contains("windows = 2, appId foot = 1, title starts with Term = 1, outputs listed = true"),
        "a table and a function narrow the list the same way: {second}"
    );
    for line in [&first, &second] {
        assert!(
            line.contains(&format!("motion(200) = {motion}, userShaders = {shaders}")),
            "the seat's reduced motion and the compositor's shader setting: {line}"
        );
    }
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn example_35_a_core_plugin_reads_the_root_members_with_the_defaults() {
    let mut session = session(Home::new());
    the_root_answers(&mut session, "200", "true");
}

/// A home whose plugin settings layer (what an earlier login's plugins wrote) switches the shaders off.
fn home_with_settings() -> Home {
    home_with_document(json!({"compositor": {"user-shaders": false}})).0
}

/// A home whose plugin settings layer asks for reduced motion (`appearance.reduced-motion`). A Rust plugin commits no document, so the
/// compositor applies it from the document it started with (`config.kdl` laid over that layer) and the seat asks for it before any window
/// exists.
fn home_with_reduced_motion() -> Home {
    home_with_document(json!({"appearance": {"reduced-motion": true}})).0
}

#[test]
fn example_35_a_core_plugin_sees_switched_off_shaders() {
    let mut session = session(home_with_settings());
    the_root_answers(&mut session, "200", "false");
}

#[test]
fn example_35_a_core_plugin_sees_reduced_motion_the_seat_asks_for() {
    let mut session = session(home_with_reduced_motion());
    the_root_answers(&mut session, "0", "true");
}

/// Whether the main seat in the compositor's tree says the user asked for reduced motion.
pub(crate) fn seat_asks_for_reduced_motion(ipc: &Path) -> bool {
    snapshot(ipc)
        .iter()
        .find(|node| node.class == "seat")
        .is_some_and(|seat| {
            seat.props
                .iter()
                .any(|prop| prop.key == "reduced_motion" && prop.value_bool)
        })
}
