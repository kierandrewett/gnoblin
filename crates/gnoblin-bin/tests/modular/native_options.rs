//! Example 38 (`examples/38-native-options`), run for real: the shipped binary serving a plugin that makes std objects with the options
//! record of their constructors.
//!
//! A constructor takes the properties its catalog names first, and then one optional record
//! (`Workspace::new_with(&objects, "main", WorkspaceOptions { .. })`). Each
//! field sets the property of its name in the same create call. What can go wrong, and what this proves:
//!
//! - a field left out is sent anyway (`None`) and overwrites the library's default: a workspace made with one option reads
//!   the library's own gaps and the id as its name for the options it did not give;
//! - the options are set after the object is made, by calls of their own: a workspace made with every option reads them at once, and one
//!   the library refuses (a negative gap) fails the create call with the library's words;
//! - a class whose constructor does not take an option sets it after it makes the object (`OutputProfile` takes only the match): the id
//!   and the settings reach the object, and an empty id or a scale out of range fails the create call with the library's words and
//!   leaves no object in the list;
//! - the positional constructor of every plugin so far changes: `Workspace("plain")` and `OutputProfile(match)` read what they always did.

use crate::support::native_plugin::{Gnoblin, std_plugins};

use super::native_std::{assert_one_core_one_std, start_std};

/// The line the plugin logs that starts with `ctoropts: ` and then `text`.
#[track_caller]
fn said(session: &mut Gnoblin, text: &str) -> String {
    let wanted = format!("ctoropts: {text}");
    session
        .wait_log(&format!("the plugin said `{wanted}`"), |line| line.contains(&wanted))
        .text
}

#[track_caller]
fn the_options_are_set_as_the_objects_are_made(session: &mut Gnoblin) {
    said(session, "running");

    // The constructor of every plugin so far is unchanged: the library's name (an empty name reads as the id) and gaps.
    said(session, "plain workspace: id=plain name=\"plain\" gaps=0/0");
    // Every option reads back at once.
    said(session, "main workspace: id=main name=\"Main\" gaps=6/12 layout=true");
    // One option: the others keep the library's defaults, they are not overwritten by an omitted field.
    said(session, "half workspace: id=half name=\"Half\" gaps=0/0");

    // A value the library refuses fails the create call with the library's words, and the id is free for the next workspace.
    let gaps = said(session, "refused gaps:");
    assert!(
        gaps.contains("gaps.inner") && gaps.contains("at least 0"),
        "the library's words about the gap: {gaps}"
    );
    said(session, "bad workspace after the refusal: id=bad name=\"bad\" gaps=0/0");
    said(session, "workspaces hold main, plain");

    // A class whose constructor takes only the match: its id and settings are set as the object is made.
    said(session, "plain profile: id=HDMI-A-9 scale=unset");
    said(session, "profile with options: id=mine scale=2");
    let id = said(session, "refused id:");
    assert!(id.contains("must be a non-empty string"), "{id}");
    let scale = said(session, "refused scale:");
    assert!(scale.contains("scale must be a number from 0.5 to 4"), "{scale}");
    // Neither refused profile is in the list: only the two that were added.
    said(session, "profiles hold 2");
    said(session, "done");

    assert_one_core_one_std(session);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn example_38_a_std_plugin_makes_objects_with_the_options_of_their_constructors() {
    let mut session = start_std(&std_plugins().options);
    the_options_are_set_as_the_objects_are_made(&mut session);
}
