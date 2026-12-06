//! Examples 44 to 47, run for real: the shipped binary on a headless backend, serving plugins whose hooks run on the compositor
//! thread.
//!
//! - Example 44's input filter rewrites a key before the compositor routes it, so example 28's chord on the remapped key runs and the
//!   chord on the key that was typed does not; switching the remapper off in `config.kdl` takes its filter out.
//! - Example 45's hit test answers for the top-left corner, and the corner fires once each time the pointer comes into it.
//! - Example 46's frame hook asks for frames until it has measured its sample, and reports the timing of presented frames.
//! - Example 47 serves a protocol from its XML: its client makes a counter, adds to it and reads the totals the plugin sends; an add
//!   that overflows is the protocol's error; switching the plugin off removes the global.
//!
//! The ordering, dropping, injection, timing and removal rules of the hook table are tested in `gnoblin-wayland` (`plugin_hooks.rs`,
//! `plugin_protocols.rs`) and the conversions of the ABI in `gnoblin-core-impl` (`hooks.rs`).

use std::process::Command;

use crate::support::native_plugin::{
    Gnoblin, Home, KEY_A, Launch, Pointer, Typist, ctl, plugin_block, plugins, save_over, screen_size,
    wait_plugin_state,
};

/// How many log lines contain `needle`.
fn count(session: &Gnoblin, needle: &str) -> usize {
    session.log().iter().filter(|line| line.text.contains(needle)).count()
}

/// `KEY_B` of `linux/input-event-codes.h`.
const KEY_B: u32 = 48;

#[test]
fn example_44_remaps_a_key_before_another_plugins_chord_and_switching_it_off_takes_the_filter_out() {
    let built = plugins();
    let launch = Launch::compositor(&[])
        .with_plugin(&built.key_remap)
        .with_plugin(&built.input);
    let mut session = Gnoblin::launch(Home::new(), launch);
    session.wait_serving();
    session.wait_log("the remapper runs", |line| line.contains("remap: running"));
    session.wait_log("the chords are bound", |line| {
        // The reload tests of example 28 build its generation 2 into the same target directory, so either may be the file.
        line.contains("input: generation ") && line.contains(" is running")
    });
    session.wait_claims(2, 0);

    // `a` is typed as `b` from now on.
    let (code, out, err) = ctl(
        &session,
        &[
            "plugin",
            "call",
            "key-remap::map",
            &KEY_A.to_string(),
            &KEY_B.to_string(),
        ],
    );
    assert_eq!((code, err.as_str()), (0, ""), "{out}\n{}", session.log_text());
    let mut typist = Typist::connect(&session.wayland());
    typist.super_plus(KEY_A);
    session.wait_for("Super+a is routed as Super+b", |session| {
        count(session, " handles Super+b") == 1
    });
    assert_eq!(
        count(&session, "input: low handles Super+a"),
        0,
        "the chord of the key typed does not run\n{}",
        session.log_text()
    );

    // Switched off, the remapper's filter is gone with its generation: `a` is `a` again.
    let config = session.home().config().join("config.kdl");
    save_over(
        &config,
        &format!(
            "native_key_remap false\n{}",
            plugin_block("native_input", &built.input, false)
        ),
    );
    wait_plugin_state(&mut session, "native_key_remap", "disabled");
    typist.super_plus(KEY_A);
    session.wait_for("Super+a is Super+a again", |session| {
        count(session, "input: low handles Super+a") == 1
    });
    assert_eq!(count(&session, " handles Super+b"), 1, "{}", session.log_text());
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn example_45_fires_the_hot_corner_once_each_time_the_pointer_comes_into_it() {
    let launch = Launch::compositor(&[]).with_plugin(&plugins().hot_corner);
    let mut session = Gnoblin::launch(Home::new(), launch);
    session.wait_serving();
    session.wait_log("the hot corner runs", |line| line.contains("hot-corner: running"));
    let (width, height) = screen_size(&session.ipc());
    // A virtual pointer is a privileged client's.
    let mut pointer = Pointer::connect(&session.wayland_privileged(), (width as u32, height as u32));
    for nth in 1..=2 {
        pointer.move_to(width as u32 / 2, height as u32 / 2);
        pointer.move_to(0, 0);
        // Moves inside the corner do not fire it again.
        pointer.move_to(1, 0);
        session.wait_log("the corner fires", |line| {
            line.contains(&format!("hot-corner: the pointer entered the top-left corner ({nth})"))
        });
    }
    assert_eq!(
        count(&session, "hot-corner: the pointer entered the top-left corner"),
        2,
        "one firing for each entry\n{}",
        session.log_text()
    );
}

#[test]
fn example_46_measures_presented_frames_from_its_frame_hook() {
    let launch = Launch::compositor(&[]).with_plugin(&plugins().frame_time);
    let mut session = Gnoblin::launch(Home::new(), launch);
    session.wait_serving();
    let line = session.wait_log("the sample is reported", |line| {
        line.contains("frame-time: ") && line.contains(": 120 frames, mean interval")
    });
    assert!(line.text.contains("missed"), "{}", line.text);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Runs example 47's client against the session with `args`: its exit code and what it printed.
fn counter_client(session: &Gnoblin, args: &[&str]) -> (Option<i32>, String, String) {
    let output = Command::new(&plugins().counter_client)
        .args(args)
        .env("WAYLAND_DISPLAY", session.wayland())
        .output()
        .expect("the client runs");
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn example_47_serves_its_protocol_to_a_client_and_switching_it_off_removes_the_global() {
    let built = plugins();
    let launch = Launch::compositor(&[]).with_plugin(&built.protocol);
    let mut session = Gnoblin::launch(Home::new(), launch);
    session.wait_serving();
    session.wait_log("the plugin serves", |line| {
        line.contains("protocol: serving example_counter_manager_v1")
    });

    let (code, out, err) = counter_client(&session, &["10", "2", "3"]);
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (Some(0), "total 10\ntotal 12\ntotal 15\n", ""),
        "{}",
        session.log_text()
    );
    session.wait_log("the plugin heard the counter made", |line| {
        line.contains("protocol: client") && line.contains("made a counter at 10")
    });

    // An add past the range of an int is the protocol's error, which ends the client's connection. The first total arrives in the
    // same read as the error, and a client library drops the events it had not dispatched when the error kills the connection,
    // so only the exit and the error's words are certain.
    let (code, out, err) = counter_client(&session, &["2147483647", "1"]);
    assert_eq!(code, Some(1), "{out}{err}");
    assert!(err.contains("the total would leave the range of an int"), "{err}");

    let config = session.home().config().join("config.kdl");
    save_over(&config, "native_protocol false\n");
    wait_plugin_state(&mut session, "native_protocol", "disabled");
    let (code, _, err) = counter_client(&session, &["1"]);
    assert_eq!(code, Some(2), "the global is gone with the plugin: {err}");
    assert!(session.exited().is_none(), "{}", session.log_text());
}
