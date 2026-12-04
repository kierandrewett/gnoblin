//! Example 37 (`examples/37-native-std-root`), run for real: the shipped binary serving a plugin that reads the members the std library adds
//! to the core's root object, and the failure modes of a member that exists only while std is loaded.
//!
//! The std catalog declares `[[augment]]` blocks for `core.gnoblin` (`workspaces`, `displays`, `scene`, `gestures`, `requestTransition`),
//! `core.output_collection` (`profiles`), and, as receiver augments that act on the object they are used on, `core.input_context`
//! (`activeDisplay`) and `core.client_collection` (`style`). The core catalog never reads them, so:
//!
//! - the core-only Rust plugin of example 35 records no `NEEDED libgnoblin-std` (`readelf -d`), which is the proof the core carries no
//!   symbol of std;
//! - a plugin that loads std reads `gnoblin.workspaces`, shows a workspace, replaces a display, reads the output profiles and runs
//!   `requestTransition`, and what the checks refuse is refused with the library's words.

use crate::support::elf::assert_plugin_dependencies;
use crate::support::native_plugin::{Gnoblin, plugins, std_plugins};

use super::native_std::{assert_one_core_one_std, start_std};

/// The line the plugin logs that starts with `stdroot: ` and then `text`.
#[track_caller]
fn said(session: &mut Gnoblin, text: &str) -> String {
    let wanted = format!("stdroot: {text}");
    session
        .wait_log(&format!("the plugin said `{wanted}`"), |line| line.contains(&wanted))
        .text
}

#[track_caller]
fn the_root_has_the_std_members(session: &mut Gnoblin) {
    said(session, "running");
    // The list is the one the root's `workspaces` member reads, and holds what the plugin added.
    said(session, "workspaces hold main, side");
    said(session, "scene metres per unit is 1: true");
    said(session, "gestures swipe threshold is positive: true");
    said(session, "requestTransition ran its work: true");
    // A transition that cannot start is refused with the library's words about the duration.
    let refused = said(session, "requestTransition refused:");
    assert!(refused.contains("duration"), "{refused}");
    // The style of every window, and a scope of its own for a selection and a selection of it; a list made by the plugin has none.
    said(session, "clients style opacity is 0.9: true");
    said(session, "a selection has its own style: true");
    said(session, "a selection of a selection has its own style: true");
    let list = said(session, "refused list style:");
    assert!(list.contains("has no style"), "a list made by the plugin: {list}");

    // With a display for the output, the area is known and a workspace is shown by itself and by its id.
    said(session, "the area is known: true");
    said(session, "show side: true");
    said(session, "side is active: true");
    said(session, "show main by id: true");
    said(session, "main is active: true");
    // `find` has the kind `Workspace` once std is loaded.
    said(session, "find Workspace by id: side");
    said(session, "find Workspace shown: main");
    // The display under the pointer, else the primary one, shows the workspace that was shown last.
    said(session, "the active display shows main: true");
    let ghost = said(session, "refused ghost:");
    assert!(
        ghost.contains("add the workspace to the list first"),
        "a workspace that is not in the list: {ghost}"
    );
    let nope = said(session, "refused nope:");
    assert!(
        nope.contains("no workspace \"nope\" in the list"),
        "an id that is not in the list: {nope}"
    );

    // The profiles of the outputs and the displays: a display of the plugin's own is replaced by another, a display of the library's is not.
    said(session, "displays hold 1");
    said(session, "profiles hold 1");
    let library = said(session, "refused library display:");
    assert!(
        library.contains("is not a display of the script"),
        "the library's display stays: {library}"
    );
    said(session, "displays hold mine");
    said(session, "replaced mine with next: next");
    said(session, "removed next: true");
    said(session, "after removing, displays hold 1");
    said(session, "removed profile: true");
    said(session, "profiles hold 0");
    said(session, "done");

    assert_one_core_one_std(session);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn example_37_a_std_plugin_reads_the_members_std_adds_to_the_core_root() {
    let mut session = start_std(&std_plugins().std_root);
    the_root_has_the_std_members(&mut session);
}

// ---- a plugin that loads no std has none of the members --------------------------------------------------------------------------

/// Failure mode: the core-only Rust plugin of example 35 records `NEEDED libgnoblin-core.so.1` and no std library, so `readelf -d` shows
/// none, and the std plugin of example 37 records both.
#[test]
fn a_core_only_rust_plugin_records_no_std_library_and_a_std_plugin_records_it() {
    assert_plugin_dependencies(&plugins().root, false);
    assert_plugin_dependencies(&std_plugins().std_root, true);
}
