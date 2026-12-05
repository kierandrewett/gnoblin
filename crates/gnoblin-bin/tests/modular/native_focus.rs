//! Keyboard focus of the example plugins, run for real: the shipped binary on a headless backend serving an example, a real Wayland
//! client that maps a window and a virtual keyboard that types.
//!
//! Focus is a plugin's: Gnoblin has no built-in focus policy, and std starts none by itself. A plugin that uses `libgnoblin-std` and
//! starts no `focus_policy` (example 2) has windows that never take the keyboard. A core-only plugin that focuses each window it hears
//! of (example 1 calls `window.focus()`) has windows that do, through that call alone. The bundled `window-state` plugin, which starts
//! `focus_policy`, gives the default desktop its focus (`bundled_plugins`, `desktop_windows`). What the client hears is what is
//! asserted: `wl_keyboard.enter`, the `activated` state of its `xdg_toplevel` configure, and the key.

use crate::support::native_plugin::{Gnoblin, KEY_ENTER, Start, Typist, plugins, std_plugins, wait_for_window};
use crate::support::{KeyLog, Mapper, STATE_ACTIVATED, Window, scene};
use std::time::Duration;

use super::native_std::start_std;

/// A client with one window of `app`, and what its keyboard hears.
struct Client {
    mapper: Mapper,
    keys: KeyLog,
}

impl Client {
    /// Connects a client and maps its window, which is number 0 of the client.
    fn map(session: &Gnoblin, app: &str) -> Client {
        let mut mapper = Mapper::connect(&session.wayland());
        let keys = mapper.keyboard();
        mapper.map_window(app, app);
        Client { mapper, keys }
    }

    /// Whether the compositor has told the client's window it is `activated`.
    fn activated(&self) -> bool {
        self.mapper.states(0).contains(&STATE_ACTIVATED)
    }
}

/// The window of `app` once the plugin has placed it for good: a layout that a plugin writes lands a turn after the window opens, so the
/// rectangle is read until it stops changing.
#[track_caller]
fn placed(session: &mut Gnoblin, app: &str) -> Window {
    wait_for_window(session, "the window is placed", app, |window| window.width > 0.0);
    let mut window = None;
    session.wait_for("the window stays where it is placed", |session| {
        let now = scene(&session.ipc()).into_iter().find(|window| window.app_id == app);
        std::thread::sleep(Duration::from_millis(300));
        let later = scene(&session.ipc()).into_iter().find(|window| window.app_id == app);
        let settled = now.is_some() && now == later;
        window = later;
        settled
    });
    window.expect("the window settled")
}

/// Waits, dispatching `client`, until `held` is true.
#[track_caller]
fn wait_client(session: &mut Gnoblin, client: &mut Client, what: &str, held: impl Fn(&Client) -> bool) {
    session.wait_for(what, |_| {
        client.mapper.roundtrip();
        held(client)
    });
}

/// A new window is not given the keyboard, and a key reaches no client: nothing in the session focuses a window.
#[track_caller]
fn no_window_takes_the_keyboard(session: &mut Gnoblin) {
    let mut client = Client::map(session, "plain");
    placed(session, "plain");
    let mut typist = Typist::connect(&session.wayland());
    typist.tap(KEY_ENTER);
    std::thread::sleep(Duration::from_millis(1500));
    client.mapper.roundtrip();
    assert!(
        !client.keys.holding() && !client.activated() && client.keys.pressed().is_empty(),
        "nothing started a focus policy, so nothing gave the new window the keyboard: {}",
        session.log_text()
    );
}

/// A new window takes the keyboard with no click: the client is entered, its configure says `activated` and a key reaches it.
#[track_caller]
fn a_new_window_takes_the_keyboard(session: &mut Gnoblin) {
    let mut client = Client::map(session, "plain");
    placed(session, "plain");
    wait_client(session, &mut client, "the new window has the keyboard", |client| {
        client.keys.holding() && client.activated()
    });
    let mut typist = Typist::connect(&session.wayland());
    typist.tap(KEY_ENTER);
    wait_client(session, &mut client, "a key reaches the new window", |client| {
        client.keys.pressed().contains(&KEY_ENTER)
    });
}

#[test]
fn example_02_starts_no_focus_policy_so_no_window_takes_the_keyboard() {
    no_window_takes_the_keyboard(&mut start_std(&std_plugins().prelude));
}

#[test]
fn example_01_focuses_each_window_it_hears_of_so_a_new_window_takes_the_keyboard() {
    let mut session = Gnoblin::start(Start::Compositor, &plugins().minimal, &[], &[]);
    session.wait_serving();
    a_new_window_takes_the_keyboard(&mut session);
}
