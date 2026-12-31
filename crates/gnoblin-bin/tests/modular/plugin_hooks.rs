//! Examples 45 to 48, run for real: the shipped binary on a headless backend, serving plugins whose hooks run on the compositor
//! thread.
//!
//! - Example 45's input filter rewrites a key before the compositor routes it, so example 28's chord on the remapped key runs and the
//!   chord on the key that was typed does not; switching the remapper off in `config.kdl` takes its filter out.
//! - Example 46's hit test answers for the top-left corner, and the corner fires once each time the pointer comes into it.
//! - Example 47's frame hook asks for frames until it has measured its sample, and reports the timing of presented frames.
//! - Example 48 serves a protocol from its XML: its client makes a counter, adds to it and reads the totals the plugin sends; an add
//!   that overflows is the protocol's error; a split makes a counter with an event; `identify` crosses a window's surface and
//!   toplevel, an output and the seat as tree nodes and back to the client's own objects; switching the plugin off removes the
//!   global, ends a held counter with its destructor event and disconnects a client that holds the manager.
//!
//! The ordering, dropping, injection, timing and removal rules of the hook table are tested in `gnoblin-wayland` (`plugin_hooks.rs`,
//! `plugin_protocols.rs`) and the conversions of the ABI in `gnoblin-core-impl` (`hooks.rs`).

use std::io::{BufRead as _, BufReader};
use std::process::{Child, Command, Stdio};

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
fn example_45_remaps_a_key_before_another_plugins_chord_and_switching_it_off_takes_the_filter_out() {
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
        &format!("native_key_remap false\n{}", plugin_block("native_input", &built.input)),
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
fn example_46_fires_the_hot_corner_once_each_time_the_pointer_comes_into_it() {
    let launch = Launch::compositor(&[]).with_plugin(&plugins().hot_corner);
    let mut session = Gnoblin::launch(Home::new(), launch);
    session.wait_serving();
    session.wait_log("the hot corner runs", |line| line.contains("hot-corner: running"));
    let (width, height) = screen_size(&session.ipc());
    // A virtual pointer is a privileged client's.
    let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));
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
fn example_47_measures_presented_frames_from_its_frame_hook() {
    let launch = Launch::compositor(&[]).with_plugin(&plugins().frame_time);
    let mut session = Gnoblin::launch(Home::new(), launch);
    session.wait_serving();
    let line = session.wait_log("the sample is reported", |line| {
        line.contains("frame-time: ") && line.contains(": 120 frames, mean interval")
    });
    assert!(line.text.contains("missed"), "{}", line.text);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Runs example 48's client against the session with `args`: its exit code and what it printed.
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

/// Starts example 48's client with `args` and waits for it to print `holding`: the lines before it, and the child, whose standard
/// output reads on from there.
fn holding_client(session: &Gnoblin, args: &[&str]) -> (Child, BufReader<std::process::ChildStdout>) {
    let mut child = Command::new(&plugins().counter_client)
        .args(args)
        .env("WAYLAND_DISPLAY", session.wayland())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the client runs");
    let mut out = BufReader::new(child.stdout.take().expect("its output"));
    let mut line = String::new();
    while line.trim_end() != "holding" {
        line.clear();
        let read = out.read_line(&mut line).expect("the client's output");
        assert_ne!(
            read,
            0,
            "the client ended before it held its objects\n{}",
            session.log_text()
        );
    }
    (child, out)
}

/// What a child that was holding printed after `holding`, its exit code and its error output.
fn finished(mut child: Child, mut out: BufReader<std::process::ChildStdout>) -> (Option<i32>, String, String) {
    let mut rest = String::new();
    std::io::Read::read_to_string(&mut out, &mut rest).expect("the client's output");
    let mut err = String::new();
    std::io::Read::read_to_string(&mut child.stderr.take().expect("its errors"), &mut err)
        .expect("the client's errors");
    let status = child.wait().expect("the client ends");
    (status.code(), rest, err)
}

#[test]
fn example_48_serves_its_protocol_to_a_client_and_switching_it_off_ends_its_objects() {
    let built = plugins();
    let launch = Launch::compositor(&[]).with_plugin(&built.protocol);
    let mut session = Gnoblin::launch(Home::new(), launch);
    session.wait_serving();
    // The plugin logs that it serves the protocol when its generation starts; the compositor advertises the global on its next
    // turn and logs that line after it. A client that binds before the advertisement finds no global.
    session.wait_log("the compositor advertises the global", |line| {
        line.contains("serves the global example_counter_manager_v1")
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

    // A split makes the new counter with the event `split`, and the new counter's total follows it.
    let (code, out, err) = counter_client(&session, &["split", "11"]);
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (Some(0), "total 11\nsplit\nhalf total 5\ntotal 6\n", ""),
        "{}",
        session.log_text()
    );

    // The compositor's objects cross as tree nodes: the window's surface and toplevel are its node, the output its screen's and the
    // seat the seat's, and each node the plugin names back reaches the client as its own object.
    let (code, out, err) = counter_client(&session, &["identify"]);
    assert_eq!((code, err.as_str()), (Some(0), ""), "{out}\n{}", session.log_text());
    let nodes: Vec<(&str, u64)> = out
        .lines()
        .find_map(|line| line.strip_prefix("identified "))
        .expect("the client prints the nodes")
        .split(' ')
        .filter_map(|pair| pair.split_once('='))
        .map(|(name, node)| (name, node.parse().expect("a node id")))
        .collect();
    let node = |name: &str| {
        nodes
            .iter()
            .find(|(given, _)| *given == name)
            .map_or(0, |(_, node)| *node)
    };
    assert_ne!(node("surface"), 0, "{out}");
    assert_eq!(
        node("surface"),
        node("toplevel"),
        "a window's surface and toplevel are one node: {out}"
    );
    assert_ne!(node("output"), 0, "{out}");
    assert_ne!(node("seat"), 0, "{out}");
    assert_ne!(node("output"), node("seat"), "{out}");
    assert!(
        out.lines().any(|line| line == "same"),
        "every object came back as the client's own: {out}"
    );
    session.wait_log("the plugin was told the nodes", |line| {
        line.contains("protocol: client") && line.contains("identified")
    });

    // Switched off, the plugin's protocol ends: the global goes, a counter is sent its destructor event `discarded` and its client
    // stays connected, and a client that holds the manager, which has no destructor event, is disconnected with an error that
    // names the plugin.
    let (counter, counter_out) = holding_client(&session, &["hold", "4"]);
    let (manager, manager_out) = holding_client(&session, &["hold-manager"]);
    let config = session.home().config().join("config.kdl");
    save_over(&config, "native_protocol false\n");
    wait_plugin_state(&mut session, "native_protocol", "disabled");
    let (code, out, err) = finished(counter, counter_out);
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (Some(0), "discarded\nalive\n", ""),
        "{}",
        session.log_text()
    );
    let (code, out, err) = finished(manager, manager_out);
    assert_eq!(code, Some(1), "{out}{err}");
    assert!(
        err.contains("the plugin native_protocol that served example_counter_manager_v1 stopped"),
        "{err}\n{}",
        session.log_text()
    );
    let (code, _, err) = counter_client(&session, &["1"]);
    assert_eq!(code, Some(2), "the global is gone with the plugin: {err}");
    assert!(session.exited().is_none(), "{}", session.log_text());
}
