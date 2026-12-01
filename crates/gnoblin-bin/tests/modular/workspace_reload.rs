//! A reload of a Python shell keeps the desktop where the user left it: a window stays on the workspace it was on, the output keeps the
//! workspace it showed, and where the user left a floating window is still where it was. The shell is a script in the shipped binary
//! on a headless backend with Wayland clients that stay connected; the workspaces are the native library's, so this is the library's own
//! hand-over (`gnoblin-std-impl`, `workspace/carry.rs`) and not something the language's runtime does, and what is asserted is what the
//! second generation reads back from the library.
//!
//! The first generation declares the workspaces `one`, `two` and `three`, moves the window titled `Mover` to `two` with floating bounds
//! the user "left", and shows `three` on the output. The second declares the same workspaces and moves nothing: it reports what the
//! library says when a window titled `Probe` opens. Without the hand-over the second generation would put every window on `one`, the
//! workspace its initial-workspace rule names, show `one` on the output and know no floating bounds.

use std::fs;

use crate::support::Mapper;
use crate::support::native_shell::{Gnoblin, Start, start_script};
use crate::{save, serving};

/// The shell of generation `tag`: `first` moves the window it is told of, `second` reports.
fn shell_text(tag: &str) -> String {
    let body = if tag == "first" {
        r#"
def moved(client, collection):
    if client.title == "Mover":
        client.move_to_workspace(two)
        client.floating_bounds = LayoutRect(x=40.0, y=50.0, width=321.0, height=222.0)
        gnoblin.outputs.at(0).show(three)
        session.log("carry: first moved Mover")


gnoblin.clients.on("added", moved)
"#
    } else {
        r#"
def report(client, collection):
    if client.title != "Probe":
        return
    for other in gnoblin.clients.to_list():
        if other.title in ("Mover", "Stayer"):
            bounds = other.floating_bounds
            width = int(bounds.width) if bounds is not None else None
            session.log(f"carry: {other.title} is on {other.workspace.id}, left at {width}")
    session.log(f"carry: the output shows {gnoblin.outputs.at(0).workspace.id}")


gnoblin.clients.on("added", report)
"#
    };
    format!(
        r#"from gnoblin import gnoblin as session
from gnoblin import Gnoblin
from gnoblin.std import LayoutRect, Workspace, Workspaces

gnoblin = Gnoblin.get()
one = Workspace("one")
two = Workspace("two")
three = Workspace("three")
for workspace in (one, two, three):
    Workspaces.get().add(workspace)
{body}
session.log("carry: {tag} running")
"#
    )
}

/// Waits for the line that holds `needle`, and returns it.
#[track_caller]
fn logged(session: &mut Gnoblin, needle: &str) -> String {
    session.wait_log(needle, |line| line.contains(needle)).text
}

#[test]
fn a_reloaded_python_shell_keeps_the_workspaces_of_windows_and_outputs_and_where_a_window_was_left() {
    let dir = tempfile::tempdir().expect("a directory for the shell");
    let shell = dir.path().join("shell.py");
    fs::write(&shell, shell_text("first")).expect("the shell");
    let mut session = start_script(Start::Compositor, &shell, &[]);
    serving(&mut session);
    logged(&mut session, "carry: first running");

    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("stayer", "Stayer");
    mapper.map_window("mover", "Mover");
    logged(&mut session, "carry: first moved Mover");

    // The second generation declares the same workspaces and moves nothing.
    let reloads = |session: &Gnoblin| {
        session
            .log()
            .iter()
            .filter(|line| line.text.contains("the shell reloaded"))
            .count()
    };
    let before = reloads(&session);
    save(&shell, &shell_text("second"));
    logged(&mut session, "carry: second running");
    session.wait_for("the reload took over", |session| reloads(session) > before);

    mapper.map_window("probe", "Probe");
    let mover = logged(&mut session, "carry: Mover is on");
    let stayer = logged(&mut session, "carry: Stayer is on");
    let output = logged(&mut session, "carry: the output shows");
    assert!(
        mover.contains("carry: Mover is on two, left at 321"),
        "the window stays on its workspace and where the user left it: {mover}\n{}",
        session.log_text()
    );
    assert!(
        stayer.contains("carry: Stayer is on one, left at None"),
        "a window that was never moved stays where it was: {stayer}"
    );
    assert!(
        output.contains("carry: the output shows three"),
        "the output keeps the workspace it showed: {output}"
    );
    mapper.roundtrip();
    assert!(!session.log_text().contains("Traceback"), "{}", session.log_text());
    assert!(session.exited().is_none(), "{}", session.log_text());
}
