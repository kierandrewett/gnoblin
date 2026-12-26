//! The `shortcuts` plugin's block of `config.kdl`: a shortcut runs its command on the key edge it names (a press, or a release with
//! `trigger "release"`), a Shift letter fires whichever case it is written in, and `enable false` binds nothing. A shortcut's keys
//! are properties or children, mixed in one entry; a `command` property is split into words as a shell would (a quoted word keeps
//! its space); a key written twice is reported at its line. The call of a plugin's export from a shortcut is
//! `bundled_plugins::gnoblinctl_plugin_call_reaches_an_export_and_prints_its_answer_and_a_call_shortcut_runs_it`.

use std::path::Path;
use std::time::Duration;

use crate::support::native_plugin::{Gnoblin, KEY_E, KEY_T, KEY_X, Typist};

use super::bundled_plugins::start;

/// How long a test waits to see that something does not happen.
const QUIET: Duration = Duration::from_millis(1500);

/// A `shortcuts` block whose shortcuts touch a file under `dir` each. `head` is written first in the block (`enabled false` turns
/// the plugin off). Lines: 1 `shortcuts {`, then `head`, then the entries.
fn block(dir: &Path, head: &str) -> String {
    let file = |name: &str| dir.join(name).display().to_string();
    format!(
        "shortcuts {{\n{head}    pressed binding=\"<Super><Shift>T\" command=\"touch '{}'\"\n    \
         released binding=\"Super+Shift+e\" {{\n        command \"touch\" \"{}\"\n        trigger \"release\"\n    }}\n    \
         off {{\n        binding \"Super+Shift+x\"\n        command \"touch\" \"{}\"\n        enable false\n    }}\n    \
         twice binding=\"Super+Shift+x\" command=\"true\" {{\n        binding \"Super+Shift+x\"\n    }}\n}}\n",
        file("pressed with space"),
        file("released"),
        file("off"),
    )
}

#[track_caller]
fn wait_file(session: &mut Gnoblin, file: &Path, what: &str) {
    session.wait_for(what, |_| file.exists());
}

#[test]
fn a_shortcut_runs_its_command_on_its_edge_and_one_switched_off_binds_nothing() {
    let dir = tempfile::tempdir().expect("a directory");
    let (_prefix, mut session) = start(&block(dir.path(), ""));
    // `twice` (line 12) writes `binding` as a property and again as a child (line 13).
    session.wait_log("a key written twice is reported at both its lines", |line| {
        line.contains(
            "config.kdl:13: `binding` of `twice` is written twice, at config.kdl:12 and config.kdl:13; write it once",
        )
    });
    // The shortcuts are bound when the compositor holds their chords: a press before that reaches no shortcut. `off` binds nothing.
    session.wait_chords_held(&["Super+Shift+T".into(), "Super+Shift+e".into()]);
    let mut keys = Typist::connect(&session.wayland());
    keys.super_shift_plus(KEY_T);
    wait_file(
        &mut session,
        &dir.path().join("pressed with space"),
        "the press shortcut ran, written as properties, its quoted word kept whole, the letter in either case",
    );
    keys.super_shift_plus(KEY_E);
    wait_file(
        &mut session,
        &dir.path().join("released"),
        "the release shortcut ran, written in both forms",
    );
    keys.super_shift_plus(KEY_X);
    std::thread::sleep(QUIET);
    assert!(!dir.path().join("off").exists(), "a shortcut with `enable false` ran");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn with_the_shortcuts_plugin_off_no_shortcut_of_its_block_is_bound() {
    let dir = tempfile::tempdir().expect("a directory");
    let (_prefix, mut session) = start(&block(dir.path(), "    enabled false\n"));
    let mut keys = Typist::connect(&session.wayland());
    keys.super_shift_plus(KEY_T);
    keys.super_shift_plus(KEY_E);
    std::thread::sleep(QUIET);
    assert!(
        !dir.path().join("pressed with space").exists(),
        "a shortcut ran with the plugin off"
    );
    assert!(
        !dir.path().join("released").exists(),
        "a shortcut ran with the plugin off"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}
