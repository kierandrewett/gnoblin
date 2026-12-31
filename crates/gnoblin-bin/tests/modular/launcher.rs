//! The bundled `launcher` plugin, end to end: the shipped binary with every bundled plugin installed, `Super+space` and the typed text
//! sent with a virtual keyboard, and a program the launcher starts that says it ran.
//!
//! - A text that names an installed application lists it under the entry, and Return starts its desktop entry: the `Exec` line's
//!   quoting is read and its field codes are taken out. An entry that is `NoDisplay`, or whose `TryExec` program is not on the
//!   session's `PATH`, is not listed; one whose `TryExec` program is there is.
//! - A text that matches no application is a command: its words are the program's arguments, and a backslash keeps a space in one.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use gnoblin_proto::tree::snapshot_node::Properties;

use crate::support::native_plugin::{Gnoblin, Home, KEY_ENTER, KEY_ESC, KEY_SPACE, Launch, Prefix, Typist, save_over};
use crate::support::{Mapper, snapshot};

use super::desktop_windows::label_prop;

/// The height of the entry with no list, and the rows and padding one match adds.
const ENTRY: f64 = 48.0;
const ONE_MATCH: f64 = 36.0 + 8.0;

const KEY_MINUS: u32 = 12;
const KEY_BACKSLASH: u32 = 43;

/// The evdev code of a character the tests type: a lowercase letter, a digit, a space, `-` or `\`.
fn code_of(c: char) -> u32 {
    match c {
        'q' => 16,
        'w' => 17,
        'e' => 18,
        'r' => 19,
        't' => 20,
        'y' => 21,
        'u' => 22,
        'i' => 23,
        'o' => 24,
        'p' => 25,
        'a' => 30,
        's' => 31,
        'd' => 32,
        'f' => 33,
        'g' => 34,
        'h' => 35,
        'j' => 36,
        'k' => 37,
        'l' => 38,
        'z' => 44,
        'x' => 45,
        'c' => 46,
        'v' => 47,
        'b' => 48,
        'n' => 49,
        'm' => 50,
        '1'..='9' => 2 + (c as u32 - '1' as u32),
        '0' => 11,
        ' ' => KEY_SPACE,
        '-' => KEY_MINUS,
        '\\' => KEY_BACKSLASH,
        other => panic!("the test has no key for {other:?}"),
    }
}

fn type_text(keys: &mut Typist, text: &str) {
    for c in text.chars() {
        keys.tap(code_of(c));
    }
}

/// The launcher's entry node, if it is open.
fn entry(session: &Gnoblin) -> Option<Properties> {
    snapshot(&session.ipc())
        .into_iter()
        .find(|node| node.class == "buffer" && node.props.iter().any(|p| p.key == "name" && p.value_text == "launcher"))
}

fn height_of(node: &Properties) -> f64 {
    node.props
        .iter()
        .find(|prop| prop.key == "height")
        .map_or(0.0, |prop| prop.value_double)
}

/// Opens the launcher with `Super+space` and waits until its entry is in the tree.
fn open(session: &mut Gnoblin, keys: &mut Typist) {
    keys.super_plus(KEY_SPACE);
    session.wait_for("the launcher opens", |session| entry(session).is_some());
}

/// Types `text` and waits until the entry shows it with `height`.
fn type_and_wait(session: &mut Gnoblin, keys: &mut Typist, text: &str, height: f64) {
    type_text(keys, text);
    session.wait_for(
        &format!("the entry shows {text:?} at a height of {height}"),
        |session| entry(session).is_some_and(|node| label_prop(&node) == text && height_of(&node) == height),
    );
}

/// A program on the session's `PATH` that writes its arguments, one a line, to `args` of the fixture directory.
fn install_program(home: &Home) {
    let program = home.root().join("bin/launcher-fixture");
    fs::write(
        &program,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$GNOBLIN_FIXTURE_DIR/args.tmp\"\nmv \"$GNOBLIN_FIXTURE_DIR/args.tmp\" \"$GNOBLIN_FIXTURE_DIR/args\"\n",
    )
    .expect("the fixture program");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("the program's mode");
}

/// The arguments the fixture program was started with, once it ran; removes the record.
fn started_with(session: &mut Gnoblin, what: &str) -> Vec<String> {
    let record = session.home().root().join("fixture/args");
    session.wait_for(what, |_| record.exists());
    let text = fs::read_to_string(&record).expect("the record");
    fs::remove_file(&record).expect("the record is removed");
    text.lines().map(str::to_owned).collect()
}

fn desktop_entry(name: &str, extra: &str) -> String {
    format!("[Desktop Entry]\nType=Application\nName={name}\n{extra}")
}

#[test]
fn the_launcher_lists_installed_applications_and_starts_one_or_runs_what_matches_none_as_a_command() {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    install_program(&home);
    home.write("config/gnoblin/config.kdl", "");
    // The session's `XDG_DATA_DIRS` is the home's `share`.
    for (file, text) in [
        (
            "fixture.desktop",
            desktop_entry(
                "Zyxwv Fixture",
                "GenericName=Test program\nTryExec=launcher-fixture\nExec=launcher-fixture --flag \"two words\" %U %f 100%%\n",
            ),
        ),
        (
            "hidden.desktop",
            desktop_entry("Zyxwv Hidden", "NoDisplay=true\nExec=launcher-fixture --wrong\n"),
        ),
        (
            "not-installed.desktop",
            desktop_entry(
                "Zyxwv Not Installed",
                "TryExec=zyxwv-not-installed\nExec=launcher-fixture --wrong\n",
            ),
        ),
    ] {
        home.write(&format!("share/applications/{file}"), &text);
    }
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    session.wait_log("the last bundled plugin runs", |line| {
        line.contains("the plugin media-keys runs from ")
    });
    let mut keys = Typist::connect(&session.wayland());

    // Escape closes the entry without starting anything.
    open(&mut session, &mut keys);
    type_and_wait(&mut session, &mut keys, "zyxwv", ENTRY + ONE_MATCH);
    keys.tap(KEY_ESC);
    session.wait_for("Escape closes the launcher", |session| entry(session).is_none());
    assert!(
        !session.home().root().join("fixture/args").exists(),
        "Escape started nothing\n{}",
        session.log_text()
    );

    // One match, the hidden and the not-installed entries not among them: Return starts it with its `Exec` line's arguments.
    open(&mut session, &mut keys);
    type_and_wait(&mut session, &mut keys, "zyxwv", ENTRY + ONE_MATCH);
    keys.tap(KEY_ENTER);
    session.wait_for("Return closes the launcher", |session| entry(session).is_none());
    assert_eq!(
        started_with(&mut session, "the application starts"),
        ["--flag", "two words", "100%"],
        "{}",
        session.log_text()
    );

    // No match: the typed text is a command, split into words, and a backslash keeps a space in a word.
    open(&mut session, &mut keys);
    type_and_wait(&mut session, &mut keys, "launcher-fixture --new-window a\\ b", ENTRY);
    keys.tap(KEY_ENTER);
    session.wait_for("Return closes the launcher", |session| entry(session).is_none());
    assert_eq!(
        started_with(&mut session, "the command starts"),
        ["--new-window", "a b"],
        "{}",
        session.log_text()
    );
}

#[test]
fn switching_the_launcher_off_while_it_is_open_takes_its_entry_and_gives_the_keyboard_back_to_the_window() {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    let config = home.write("config/gnoblin/config.kdl", "");
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    session.wait_log("the last bundled plugin runs", |line| {
        line.contains("the plugin media-keys runs from ")
    });
    let mut client = Mapper::connect(&session.wayland());
    let keys = client.keyboard();
    client.map_window("held", "held");
    session.wait_for("the new window has the keyboard", |_| {
        client.roundtrip();
        keys.holding()
    });

    // The launcher's entry takes the keyboard from the window: a key typed now is the entry's text, and the window never gets it.
    let mut typist = Typist::connect(&session.wayland());
    open(&mut session, &mut typist);
    type_and_wait(&mut session, &mut typist, "a", ENTRY);
    client.roundtrip();
    assert!(
        !keys.pressed().contains(&code_of('a')),
        "the entry has the keyboard, so the window heard no key: {:?}",
        keys.pressed()
    );

    // `enabled false` stops the plugin: the entry it made with `create_node` goes, and the keyboard is the window's again.
    save_over(&config, "launcher {\n    enabled false\n}\n");
    session.wait_log("the plugin is switched off", |line| {
        line.contains("the plugin launcher is disabled")
    });
    session.wait_for("the entry is gone", |session| entry(session).is_none());
    session.wait_for("the window has the keyboard again", |_| {
        client.roundtrip();
        keys.holding()
    });
    typist.tap(code_of('b'));
    session.wait_for("a key reaches the window, not the stopped plugin", |_| {
        client.roundtrip();
        keys.pressed().contains(&code_of('b'))
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}
