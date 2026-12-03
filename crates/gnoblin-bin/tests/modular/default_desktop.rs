//! The built-in default desktop run for real: `gnoblin` with no shell named and none in any tier, installed in a prefix with the
//! desktop beside its core, started as the guardian on a headless backend with real Wayland clients.
//!
//! What is asserted is what the session holds: the stock `ext_workspace_manager_v1` client is told the four workspaces `1` to `4`,
//! with `1` the one shown, a window that asks for server-side decorations gets a titlebar that draws its title, a maximise request is
//! answered by filling the work area, `Super+2` shows workspace `2` and hides the window of the first, `Super+4` shows `4` and
//! `Super+5`, past the last one, does nothing.

use crate::screen_of;
use crate::support::native_shell::{Gnoblin, Home, Launch, Prefix, Typist, wait_for_nodes};
use crate::support::{Mapper, Window, scene, snapshot};

use super::native_frame::draws_under;
use super::native_workspaces::Panel;

/// The evdev codes of the `2`, `4` and `5` keys.
const KEY_2: u32 = 3;
const KEY_4: u32 = 5;
const KEY_5: u32 = 6;

/// The window of `app` as the compositor holds it, when it holds one.
fn window_of(session: &Gnoblin, app: &str) -> Option<Window> {
    scene(&session.ipc()).into_iter().find(|window| window.app_id == app)
}

/// Whether no window node of `app` is shown: its `visible` is false (true is the default and is not carried).
fn hidden(session: &Gnoblin, app: &str) -> bool {
    !snapshot(&session.ipc())
        .iter()
        .filter(|node| node.class == "window" && node.app_id == app)
        .any(|node| node.props.iter().all(|prop| prop.key != "visible" || prop.value_bool))
}

#[test]
fn with_no_shell_named_the_session_runs_the_built_in_desktop() {
    let prefix = Prefix::new();
    let desktop = prefix.install_desktop();
    let mut session = Gnoblin::launch(Home::new(), Launch::guardian(&[]).with_binary(prefix.binary()));
    let chosen = session.wait_log("the guardian runs the built-in desktop", |line| {
        line.contains("so the built-in desktop runs")
    });
    assert!(chosen.text.contains(&desktop.display().to_string()), "{}", chosen.text);
    session.wait_serving();
    session.wait_log("the desktop serves in process", |line| {
        line.contains("serves in process")
    });

    // The four workspaces are listed, and the first of them is the one shown.
    let mut panel = Panel::connect(&session.wayland_privileged());
    session.wait_for("workspaces 1 to 4 are listed", |_| {
        panel.workspaces() == ["1", "2", "3", "4"]
    });
    session.wait_for("workspace 1 is shown", |_| panel.active() == ["1"]);

    // A window that asks for server-side decorations gets the stock titlebar, which draws its title.
    let mut mapper = Mapper::connect(&session.wayland()).requesting_server_side();
    mapper.map_window("framed", "stays");
    session.wait_for("the window is in the tree", |session| {
        window_of(session, "framed").is_some()
    });
    let window = window_of(&session, "framed").expect("the window is in the tree").id;
    wait_for_nodes(
        &mut session,
        "the window has a titlebar that draws its title",
        |nodes| draws_under(nodes, window, "stays"),
    );

    // A maximise request is answered: the window fills the work area.
    let (width, height) = screen_of(&session);
    mapper.maximize(0);
    session.wait_for("the maximised window fills the work area", |session| {
        window_of(session, "framed").is_some_and(|window| window.width >= width * 0.9 && window.height >= height * 0.8)
    });

    // Super+2 shows the second workspace, and the window of the first is hidden with it.
    let mut keys = Typist::connect(&session.wayland());
    keys.super_plus(KEY_2);
    session.wait_for("Super+2 shows workspace 2", |_| panel.active() == ["2"]);
    session.wait_for("the window of workspace 1 is hidden", |session| {
        hidden(session, "framed")
    });

    // Four workspaces: Super+4 shows the fourth, and Super+5 is past the last one, so it does nothing.
    keys.super_plus(KEY_4);
    session.wait_for("Super+4 shows workspace 4", |_| panel.active() == ["4"]);
    keys.super_plus(KEY_5);
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(panel.active(), ["4"], "there is no fifth workspace");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// `config.kdl` with one autostart entry for each named marker file, which runs `touch` on it.
fn autostart_config(markers: &[(&str, &std::path::Path)]) -> String {
    let mut text = String::from("autostart {\n");
    for (name, marker) in markers {
        text.push_str(&format!(
            "    {name} {{\n        command \"touch\" \"{}\"\n    }}\n",
            marker.display()
        ));
    }
    text.push_str("}\n");
    text
}

/// The autostart entries of `config.kdl` start with a session that runs the built-in desktop, which commits no document of its own,
/// and an entry added to the file while the session runs starts too: the compositor, which reads the file, tells the guardian each
/// document it accepts.
#[test]
fn the_autostart_entries_of_config_kdl_start_under_the_built_in_desktop() {
    let prefix = Prefix::new();
    prefix.install_desktop();
    let home = Home::new();
    let fixture = home.root().join("fixture");
    let (first, second) = (fixture.join("welcome"), fixture.join("later"));
    home.write("config/gnoblin/config.kdl", &autostart_config(&[("welcome", &first)]));
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    session.wait_for("the autostart entry of config.kdl runs", |_| first.exists());

    session.home().write(
        "config/gnoblin/config.kdl",
        &autostart_config(&[("welcome", &first), ("later", &second)]),
    );
    session.wait_for("the entry added to config.kdl while the session runs runs", |_| {
        second.exists()
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}
