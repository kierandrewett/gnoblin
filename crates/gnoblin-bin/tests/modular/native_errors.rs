//! Example 39 (`examples/39-native-errors`), run for real: the shipped binary serving a plugin that makes the failures a call can have and
//! logs what each one says.
//!
//! What it asserts is what the plugin logs about the failure it caught. A call the library refuses gives a `Fail` with a `code` and a
//! `target`, `Class#id.member`. The failure modes, each of which must be told apart from the others:
//!
//! - a refused write: a second `InputContext` whose name is taken is refused with `already_exists`, and the target names the manager's
//!   member that was called (`InputManager`, `add_context`, which has no id and so no `#`);
//! - a call on an object that is gone: a window that has closed is still a `Client`, and `close()` on it is refused with `not_found` and
//!   the target `Client#<id>.close`, the id being the window's own. The plugin logs a line when it is told a window appeared, and the
//!   window is closed after that line: a window that opens and closes within one batch of the tree is told of neither way;
//! - a bad argument: a context with no name has no code;
//! - nothing is the wrong way round: the first context is accepted and a closed window is never answered.

use crate::support::Mapper;
use crate::support::native_plugin::{Gnoblin, Home, Launch, plugins};

/// The line the plugin logged that holds `needle`, once it has.
#[track_caller]
fn logged(session: &mut Gnoblin, needle: &str) -> String {
    session.wait_log(needle, |line| line.contains(needle)).text
}

/// The target a line names, as `target=<text>` up to the next space (the log adds its own fields after the plugin's text).
fn target_of(line: &str) -> &str {
    line.split_once("target=")
        .and_then(|(_, target)| target.split_whitespace().next())
        .unwrap_or("")
}

#[track_caller]
fn the_failures_say_why(session: &mut Gnoblin) {
    session.wait_log("the plugin is running", |line| line.contains("errors: running"));

    // A refused write: the name is taken.
    let taken = logged(session, "errors: a taken name is refused: ");
    assert!(
        taken.contains("code=already_exists"),
        "a taken name is already_exists: {taken}"
    );
    let target = target_of(&taken);
    let member = target.to_lowercase().replace('_', "");
    assert!(
        target.starts_with("InputManager") && member.ends_with("addcontext"),
        "the target is the manager's member: {taken}"
    );
    assert!(
        !session.log_text().contains("a taken name was accepted"),
        "{}",
        session.log_text()
    );

    // A bad argument has no code, and is not a refused call.
    let bad = logged(session, "errors: a bad argument is refused: ");
    assert!(
        bad.contains("TypeError=true"),
        "a name that is empty is a bad argument, which has no code: {bad}"
    );
    assert!(
        !session.log_text().contains("an empty name was accepted"),
        "{}",
        session.log_text()
    );

    // A call on an object that is gone: the window closed, and its `Client` says it is gone. The window is closed once
    // the plugin has been told of it. The plugin's model reads the tree a batch at a time, and a window that opens and
    // closes inside one batch is gone when the batch is read, so the plugin is told of it neither way: closed once the
    // compositor had published it, the plugin still logged no closed window (Fedora 43 job 139077575345), because the
    // open and the close reached it in one batch.
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("foot", "Terminal");
    logged(session, "errors: a window appeared");
    mapper.close_window(0);
    let gone = logged(session, "errors: Terminal: a closed window is refused: ");
    assert!(
        gone.contains("code=not_found"),
        "a window that is gone is not_found: {gone}"
    );
    let target = target_of(&gone);
    assert!(
        target.starts_with("Client#")
            && target.ends_with(".close")
            && target["Client#".len()..target.len() - ".close".len()]
                .chars()
                .all(|c| c.is_ascii_digit())
            && target.len() > "Client#.close".len(),
        "the target is Client#<id>.close: {gone}"
    );
    assert!(
        !session.log_text().contains("a closed window was answered"),
        "a closed window is never answered: {}",
        session.log_text()
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn example_39_a_core_plugin_reads_the_code_and_target_of_a_failed_call() {
    let launch = Launch::compositor(&[]).with_plugin(&plugins().errors);
    let mut session = Gnoblin::launch(Home::new(), launch);
    session.wait_serving();
    the_failures_say_why(&mut session);
}
