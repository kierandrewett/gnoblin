//! Program plugins: plugins that are programs of their own, which the compositor starts, serves the plugin API to over a socket,
//! supervises and reloads. Example 49 (`examples/49-program-rust`) and the tests' program (`tests/program-fixture`) run in a real
//! headless session, pressed with a virtual keyboard, beside real Wayland clients; what each test asserts is what the session's tree,
//! its log and `gnoblinctl` say.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::near;
use crate::support::Mapper;
use crate::support::native_plugin::{
    Gnoblin, Home, KEY_O, KEY_P, Launch, Pointer, Typist, ctl, plugin_row, program_plugins, save_over, scene_ids,
    screen_size, wait_plugin_state,
};

/// The evdev code of `h`.
const KEY_H: u32 = 35;

/// A block of `config.kdl` for the program at `path`, as the plugin `name`, with `keys` (lines of the plugin's own settings).
fn block(name: &str, path: &Path, keys: &[&str]) -> String {
    let mut text = format!("{name} {{\n    path \"{}\"\n", path.display());
    for key in keys {
        text.push_str(&format!("    {key}\n"));
    }
    text.push_str("}\n");
    text
}

/// A session whose `config.kdl` is `config`, with the program files `programs` (a name under the home, and the file copied there)
/// in place first. Returns the session and the paths the programs were copied to, in order.
fn start(programs: &[(&str, &Path)], config: impl FnOnce(&[PathBuf]) -> String) -> (Gnoblin, Vec<PathBuf>) {
    let home = Home::new();
    let live: Vec<PathBuf> = programs
        .iter()
        .map(|(name, from)| home.copy(from, &format!("live/{name}")))
        .collect();
    home.write("config/gnoblin/config.kdl", &config(&live));
    let mut session = Gnoblin::launch(home, Launch::compositor(&[]));
    session.wait_serving();
    (session, live)
}

/// A program that is a shell script: `#!/bin/sh` and `body`, with its execute bit.
fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("the script");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("the script's mode");
    path
}

/// Replaces the program at `live` with `from` the way a build does: a new file renamed over the old one.
fn swap_in(from: &Path, live: &Path) {
    let part = live.with_extension("part");
    fs::copy(from, &part).expect("the replacement is written");
    fs::rename(&part, live).expect("the replacement takes the name");
}

/// The process the plugin's line `program: running as process N` names, the `nth` such line of the log (from 0).
#[track_caller]
fn process_of(session: &mut Gnoblin, nth: usize) -> u32 {
    session.wait_for(&format!("program line {nth} says its process"), |session| {
        session
            .log()
            .iter()
            .filter(|line| line.text.contains("program: running as process "))
            .count()
            > nth
    });
    let line = session
        .log()
        .into_iter()
        .filter(|line| line.text.contains("program: running as process "))
        .nth(nth)
        .expect("the line");
    let at = line.text.find("running as process ").expect("the words") + "running as process ".len();
    line.text[at..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .expect("a process id")
}

/// `gnoblinctl plugin call ARGS`: the exit code, standard output and standard error.
fn call(session: &Gnoblin, args: &[&str]) -> (u8, String, String) {
    let mut all = vec!["plugin", "call"];
    all.extend_from_slice(args);
    ctl(session, &all)
}

/// The generation `plugin list` shows for the plugin `name`.
fn generation(session: &Gnoblin, name: &str) -> u64 {
    plugin_row(session, name)
        .and_then(|row| row["generation"].as_u64())
        .unwrap_or_default()
}

/// How many lines of the log contain `words`.
fn count(session: &Gnoblin, words: &str) -> usize {
    session.log().iter().filter(|line| line.text.contains(words)).count()
}

/// The left edges of the windows, by application id.
fn lefts(session: &Gnoblin) -> Vec<(String, f64)> {
    crate::support::scene(&session.ipc())
        .into_iter()
        .map(|window| (window.app_id, window.x))
        .collect()
}

/// (a) Two programs start and say they are ready. The key one binds fires on a virtual keyboard's press and lines the real windows
/// up; the other's key calls the first one's export, and so does `gnoblinctl plugin call`.
#[test]
fn a_program_plugin_starts_takes_its_key_places_windows_and_answers_its_export() {
    let example = &program_plugins().example;
    let (mut session, _live) = start(&[("program-a", example), ("program-b", example)], |live| {
        format!(
            "{}{}",
            block("program-a", &live[0], &["greeting \"hello from a\""]),
            block(
                "program-b",
                &live[1],
                &["key \"<Super>o\"", "call \"program-rust::count\""]
            )
        )
    });
    for name in ["program-a", "program-b"] {
        let row = wait_plugin_state(&mut session, name, "running");
        assert_eq!(row["kind"], "executable", "{row}");
    }
    session.wait_log("program-a read its block", |line| line.contains("hello from a"));
    let (a, b) = (process_of(&mut session, 0), process_of(&mut session, 1));
    assert_ne!(a, b, "two processes");
    assert_ne!(a, session.pid(), "the program is not the compositor");
    session.wait_claims(2, 0);

    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("first", "first");
    mapper.map_window("second", "second");
    let mut typist = Typist::connect(&session.wayland());
    typist.super_plus(KEY_P);
    session.wait_log("program-a's key ran", |line| {
        line.contains("<Super>p pressed 1 times, 2 windows lined up")
    });
    session.wait_for("the windows are in a row", |session| {
        let lefts = lefts(session);
        lefts.len() == 2 && lefts.iter().any(|(_, x)| near(*x, 20.0)) && lefts.iter().any(|(_, x)| near(*x, 440.0))
    });

    // program-b's key asks program-a's export over the compositor: one program answers the other.
    typist.super_plus(KEY_O);
    session.wait_log("program-b called program-a's export", |line| {
        line.contains("program: program-rust::count answered 1")
    });

    let (code, out, err) = call(&session, &["program-rust::count"]);
    assert_eq!((code, out.trim(), err.as_str()), (0, "1", ""), "{}", session.log_text());
    mapper.roundtrip();
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// (b) A program killed outright: its generation retires and every registration goes with it (the seat claim of its key is
/// released), and it starts again as a new process.
#[test]
fn the_registrations_of_a_program_that_was_killed_are_gone_and_it_starts_again() {
    let example = &program_plugins().example;
    let (mut session, _live) = start(&[("program-a", example)], |live| block("program-a", &live[0], &[]));
    wait_plugin_state(&mut session, "program-a", "running");
    let first = generation(&session, "program-a");
    let process = process_of(&mut session, 0);
    session.wait_claims(1, 0);

    rustix::process::kill_process(
        rustix::process::Pid::from_raw(i32::try_from(process).expect("a pid")).expect("a pid"),
        rustix::process::Signal::KILL,
    )
    .expect("the program is killed");
    session.wait_log("the plugin crashed", |line| {
        line.contains("the plugin program-a crashed") && line.contains("registrations removed")
    });
    session.wait_claims(1, 1);

    // It starts again after its back-off, as a new process in a new generation, and takes its key again.
    wait_plugin_state(&mut session, "program-a", "running");
    let again = process_of(&mut session, 1);
    assert_ne!(again, process);
    assert!(generation(&session, "program-a") > first);
    session.wait_claims(2, 1);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// (c) A program that ends at once, every time: `crashed`, started again after 1 s and then 2 s, and `failed` at the third end within
/// 30 s. A save of `config.kdl` that leaves its block as it was, during a back-off, does not start it early.
#[test]
fn a_program_that_keeps_crashing_backs_off_and_then_fails() {
    let dir = tempfile::tempdir().expect("a directory");
    let crasher = script(dir.path(), "crasher", "exit 3");
    let (mut session, live) = start(&[("crasher", &crasher)], |live| block("crasher", &live[0], &[]));
    // During the second back-off (2 s), config.kdl is saved with the same text: the session reads it again and applies its plugin set.
    session.wait_for("the second crash", |session| {
        count(session, "crashed: it exited with code 3") == 2
    });
    let reads = count(&session, "the configuration was read again: applying its plugin set");
    save_over(
        &session.home().config().join("config.kdl"),
        &block("crasher", &live[0], &[]),
    );
    session.wait_for("the saved config.kdl is read again", |session| {
        count(session, "the configuration was read again: applying its plugin set") > reads
    });
    let reread = session
        .log()
        .into_iter()
        .filter(|line| {
            line.text
                .contains("the configuration was read again: applying its plugin set")
        })
        .nth(reads)
        .expect("the line")
        .at;
    let row = wait_plugin_state(&mut session, "crasher", "failed");
    assert!(
        row["error"]
            .as_str()
            .is_some_and(|error| error.contains("crashed three times within 30 s")),
        "{row}"
    );
    let starts: Vec<Instant> = session
        .log()
        .into_iter()
        .filter(|line| line.text.contains("the plugin crasher starts "))
        .map(|line| line.at)
        .collect();
    assert_eq!(starts.len(), 3, "{}", session.log_text());
    assert!(
        starts[1] < reread && reread < starts[2],
        "the save was read during the second back-off\n{}",
        session.log_text()
    );
    assert!(
        session
            .find(|line| line.contains("loads again before its back-off ends"))
            .is_none(),
        "{}",
        session.log_text()
    );
    let waits = [starts[1] - starts[0], starts[2] - starts[1]];
    assert!(
        waits[0] >= Duration::from_millis(900) && waits[1] >= Duration::from_millis(1900) && waits[1] > waits[0],
        "back-offs of 1 s then 2 s: {waits:?}\n{}",
        session.log_text()
    );
    assert_eq!(
        count(&session, "crashed: it exited with code 3"),
        2,
        "{}",
        session.log_text()
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// (d) A new build of the program replaces the file: the plugin reloads into a new process and generation, and a Wayland client that
/// was connected stays connected with the same windows.
#[test]
fn replacing_the_program_reloads_it_and_a_connected_client_stays() {
    let example = &program_plugins().example;
    let (mut session, live) = start(&[("program-a", example)], |live| block("program-a", &live[0], &[]));
    wait_plugin_state(&mut session, "program-a", "running");
    let first = generation(&session, "program-a");
    let process = process_of(&mut session, 0);
    session.wait_claims(1, 0);

    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("kept", "kept");
    session.wait_for("the window is in the tree", |session| {
        scene_ids(&session.ipc()).contains_key("kept")
    });
    let ids = scene_ids(&session.ipc());

    swap_in(example, &live[0]);
    session.wait_log("the plugin reloaded", |line| {
        line.contains("the plugin program-a reloaded: generation")
    });
    let again = process_of(&mut session, 1);
    assert_ne!(again, process, "a new process");
    assert!(generation(&session, "program-a") > first);
    // The old generation's claim is released and the new one's made.
    session.wait_claims(2, 1);

    // The same client and window: it never reconnected, and its round trips are answered.
    mapper.roundtrip();
    assert_eq!(scene_ids(&session.ipc()), ids);
    let mut typist = Typist::connect(&session.wayland());
    typist.super_plus(KEY_P);
    session.wait_log("the new generation took the key", |line| {
        line.contains("<Super>p pressed 1 times, 1 windows lined up")
    });
    mapper.roundtrip();
    assert_eq!(scene_ids(&session.ipc()), ids);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// (e) A reload whose new program does not start: the generation that served keeps serving, its key and its export.
#[test]
fn a_reload_that_fails_keeps_the_old_generation_serving() {
    let example = &program_plugins().example;
    let dir = tempfile::tempdir().expect("a directory");
    let broken = script(dir.path(), "broken", "exit 1");
    let (mut session, live) = start(&[("program-a", example)], |live| block("program-a", &live[0], &[]));
    wait_plugin_state(&mut session, "program-a", "running");
    let first = generation(&session, "program-a");
    session.wait_claims(1, 0);
    let mut typist = Typist::connect(&session.wayland());
    typist.super_plus(KEY_P);
    session.wait_log("the key ran", |line| line.contains("<Super>p pressed 1 times"));

    swap_in(&broken, &live[0]);
    session.wait_log("the reload failed", |line| {
        line.contains("the plugin program-a did not reload and keeps running")
    });
    let row = wait_plugin_state(&mut session, "program-a", "running");
    assert_eq!(row["generation"].as_u64(), Some(first), "{row}");
    let (code, out, err) = call(&session, &["program-rust::count"]);
    assert_eq!((code, out.trim(), err.as_str()), (0, "1", ""), "{}", session.log_text());
    typist.super_plus(KEY_P);
    session.wait_log("the old generation still takes the key", |line| {
        line.contains("<Super>p pressed 2 times")
    });
    assert_eq!(session.claims_applied(), (1, 0), "{}", session.log_text());
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// (f) A program that hangs in a callback stalls nothing else: the compositor goes on drawing frames and answering clients, another
/// program answers its export at once, and the hung program's export calls time out after 2 s each until the third kills it.
#[test]
fn a_hung_program_stalls_neither_the_compositor_nor_the_other_plugins() {
    let programs = program_plugins();
    let (mut session, _live) = start(
        &[("fixture", &programs.fixture), ("program-a", &programs.example)],
        |live| {
            format!(
                "{}{}",
                block("fixture", &live[0], &["mode \"hang\""]),
                block("program-a", &live[1], &[])
            )
        },
    );
    wait_plugin_state(&mut session, "fixture", "running");
    wait_plugin_state(&mut session, "program-a", "running");
    session.wait_claims(2, 0);
    let (code, out, _) = call(&session, &["fixture::ping"]);
    assert_eq!((code, out.trim()), (0, "pong"), "{}", session.log_text());

    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("drawn", "drawn");
    let mut typist = Typist::connect(&session.wayland());
    typist.super_plus(KEY_H);
    session.wait_log("the fixture hangs", |line| line.contains("fixture: hanging"));

    for attempt in 1..=3 {
        let asked = Instant::now();
        let (code, out, err) = call(&session, &["fixture::ping"]);
        let took = asked.elapsed();
        assert_ne!(code, 0, "attempt {attempt}: {out}");
        assert!(err.contains("did not answer within 2 s"), "attempt {attempt}: {err}");
        assert!(
            took >= Duration::from_millis(1500) && took < Duration::from_secs(10),
            "attempt {attempt} took {took:?}"
        );
        // Meanwhile the compositor answers and draws, and the other program answers at once.
        mapper.roundtrip();
        assert!(
            mapper.frame(0, Duration::from_secs(5)),
            "a frame is drawn while the program hangs"
        );
        let asked = Instant::now();
        let (code, out, err) = call(&session, &["program-rust::count"]);
        assert_eq!((code, out.trim(), err.as_str()), (0, "0", ""));
        assert!(asked.elapsed() < Duration::from_secs(1), "{:?}", asked.elapsed());
    }
    session.wait_log("the hung program was stopped", |line| {
        line.contains("the plugin fixture crashed") && line.contains("missed their 2 s deadline 3 times")
    });
    // It starts again after its back-off, and answers.
    wait_plugin_state(&mut session, "fixture", "running");
    session.wait_for("the new fixture answers", |session| {
        let (code, out, _) = call(session, &["fixture::ping"]);
        code == 0 && out.trim() == "pong"
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// (g) What runs plugin code inside the compositor is refused to a program, as unsupported: the input, hit-test and frame hooks, a
/// served protocol, a provider, a write stage and a tracker. The program runs on.
#[test]
fn a_program_is_refused_hooks_protocols_providers_write_stages_and_trackers() {
    let fixture = &program_plugins().fixture;
    let (mut session, _live) = start(&[("fixture", fixture)], |live| {
        block("fixture", &live[0], &["mode \"refused\""])
    });
    wait_plugin_state(&mut session, "fixture", "running");
    session.wait_log("the fixture is ready", |line| {
        line.contains("fixture: ready in mode refused")
    });
    for what in [
        "hook_input",
        "hook_hit_test",
        "hook_frame",
        "protocol_serve",
        "set_write_stage",
        "provider_register",
        "track",
    ] {
        assert!(
            session
                .find(|line| line.contains(&format!("fixture: refused {what}: Unsupported")))
                .is_some(),
            "{what} is refused as unsupported:\n{}",
            session.log_text()
        );
    }
    assert_eq!(count(&session, "fixture: allowed"), 0, "{}", session.log_text());
    let (code, out, _) = call(&session, &["fixture::ping"]);
    assert_eq!((code, out.trim()), (0, "pong"), "{}", session.log_text());
}

/// (h) The pointer rests where a program's node will appear, and does not move while the program starts: the node's listener still
/// hears the enter, at the place in the node's own coordinates, and then the leave when the pointer goes off. The program's entry
/// function stays open for 2 s after it sent the node, so the compositor sent the enter while the generation was staged.
#[test]
fn a_program_node_under_a_resting_pointer_hears_the_enter_it_started_under() {
    let fixture = &program_plugins().fixture;
    let (mut session, live) = start(&[("fixture", fixture)], |_| String::new());
    let (width, height) = screen_size(&session.ipc());
    assert!(
        width >= 400.0 && height >= 400.0,
        "a screen that holds the node: {width} x {height}"
    );
    let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));
    // The node is at (100, 100), 200 x 200: the pointer rests 40 right of and 70 below its corner, and stays there.
    pointer.move_to(140, 170);

    save_over(
        &session.home().config().join("config.kdl"),
        &block("fixture", &live[0], &["mode \"hover\""]),
    );
    wait_plugin_state(&mut session, "fixture", "running");
    session.wait_log("the node heard the pointer that was already over it", |line| {
        line.contains("fixture: hover enter 40 70")
    });
    assert_eq!(count(&session, "fixture: hover enter"), 1, "{}", session.log_text());
    assert_eq!(
        count(&session, "fixture: hover motion"),
        0,
        "the pointer never moved\n{}",
        session.log_text()
    );
    assert_eq!(count(&session, "fixture: hover leave"), 0, "{}", session.log_text());

    pointer.move_to(width as u32 - 10, height as u32 - 10);
    session.wait_log("the node heard the pointer leave", |line| {
        line.contains("fixture: hover leave")
    });
    assert_eq!(count(&session, "fixture: hover enter"), 1, "{}", session.log_text());
    assert!(session.exited().is_none(), "{}", session.log_text());
}
