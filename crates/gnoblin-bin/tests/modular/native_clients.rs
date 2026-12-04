//! Example 36 (`examples/36-native-clients`), run for real: the shipped binary serving a plugin that passes a window, as the core's
//! `Client`, to the classes of `libgnoblin-std` that take one: `Decorations.insetOf`, `WindowMenus.show` and the clients of a workspace
//! (`add`, `contains`).
//!
//! What it asserts is what the plugin logs about what the libraries answered. A live window is accepted by each member and the library
//! resolves it to the right window: the menu it opens is the window's (`menu.client` is the client's id). The failure modes are the ones a
//! plugin can reach:
//!
//! - the window's id as text where a `Client` is taken, and an object of another class of the core (the root object), cannot be written:
//!   the typed API takes `&Client`;
//! - a window that has closed is still a `Client` whose last values can be read (the title in the line), and the library says it is gone
//!   (`E_NO_SUCH_NODE`, `Client#<id>.<member>: the client is gone`), the words the core uses for a write to the same window.
//!
//! A handle that was released is refused as stale; a Rust `Client` releases it when it is dropped, so that case is proved over the object
//! protocol itself, in `crates/gnoblin-std-impl/tests/client_handles.rs`.

use crate::support::Mapper;
use crate::support::native_plugin::{Gnoblin, std_plugins};

use super::native_std::{assert_one_core_one_std, start_std};

/// The line the plugin logged that holds `needle`, once it has.
#[track_caller]
fn logged(session: &mut Gnoblin, needle: &str) -> String {
    session.wait_log(needle, |line| line.contains(needle)).text
}

#[track_caller]
fn the_plugin_passes_a_client(session: &mut Gnoblin) {
    session.wait_log("the plugin is running", |line| line.contains("clients: running"));
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("foot", "Terminal");

    // Each member takes the window the core made, and the library resolves it to the right one.
    logged(session, "clients: Terminal: the frame takes 0 0 0 0");
    logged(session, "clients: Terminal: it is in main: true");
    // The workspace told the plugin of the window with the core's `Client`: the very object the core's own collection gives.
    logged(session, "clients: Terminal: the library's client is the core's: true");
    logged(session, "clients: Terminal: the menu is for the window: true");
    // The members the library adds to the core's `Client` and `Output`: the window's workspace and a move away and back, which a move to
    // the workspace it is in already refuses; the window's own style and its warnings; the keyboard move, refused before `Repositioning`
    // starts; and the workspace the output shows, which `show` changes.
    logged(session, "clients: Terminal: its workspace is main: true");
    logged(session, "clients: Terminal: moved to side: true, now in side: true");
    logged(session, "clients: Terminal: moved back: true, again refused: true");
    logged(session, "clients: Terminal: its own style holds 0.8: true");
    logged(session, "clients: Terminal: its style warnings are a list: true");
    // A selection styles the windows it holds and no others; a selection that can hold no window has no style.
    logged(session, "clients: Terminal: an empty any list has no style: true");
    logged(
        session,
        "clients: Terminal: an app id outside its any list has no style: true",
    );
    logged(
        session,
        "clients: Terminal: only the matching selections style it: true",
    );
    logged(
        session,
        "clients: Terminal: keyboard move before Repositioning starts: false",
    );
    logged(session, "clients: Terminal: the output shows main: true");
    logged(session, "clients: Terminal: the output showed side: true");
    // `client.output` and `moveToOutput`, `client.frameInset`, `output.area` and `gnoblin.show`.
    logged(session, "clients: Terminal: its output is the first: true");
    logged(
        session,
        "clients: Terminal: a move to the output it is on is refused: true",
    );
    logged(session, "clients: Terminal: its frame inset has 4 sides: true");
    logged(session, "clients: Terminal: the output's area is inside it: true");
    logged(session, "clients: Terminal: gnoblin.show showed side: true");
    // `client.floating` and `floatingBounds` are written as well as read.
    logged(session, "clients: Terminal: it floats once set: true");
    logged(session, "clients: Terminal: it keeps its floating bounds: true");
    logged(session, "clients: Terminal: it forgets them: true");

    let log = session.log_text();
    assert!(
        !log.contains("an id is refused") && !log.contains("another class is refused"),
        "the Rust types take a `Client` and nothing else, so there is nothing to refuse at run time: {log}"
    );

    // The window closes. Its `Client` is still readable (the title is in the line), and the library says the window is gone.
    mapper.close_window(0);
    let gone = logged(session, "clients: Terminal: a closed window is refused: ");
    assert!(
        gone.contains("Client#") && gone.contains("the client is gone"),
        "the words the core uses for a window that is gone: {gone}"
    );
    assert!(
        !session.log_text().contains("a closed window was answered"),
        "a closed window is never answered: {}",
        session.log_text()
    );
    assert_one_core_one_std(session);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn example_36_a_core_plugin_passes_a_client_to_the_std_classes() {
    let mut session = start_std(&std_plugins().clients);
    the_plugin_passes_a_client(&mut session);
}
