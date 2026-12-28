//! The bundled plugins run for real: `gnoblin` with no plugin named and no `config.kdl`, installed in a prefix with the bundled
//! plugins beside its core, started as the guardian on a headless backend with real Wayland clients.
//!
//! What is asserted is what the session holds: with no `config.kdl` no workspace is declared, so the stock `ext_workspace_manager_v1`
//! client is told of none and `Super+2` switches nothing; a window that asks for server-side decorations gets a titlebar that draws its
//! title and a maximise request is answered by filling the work area. The workspaces a `workspace-switcher` block declares are listed
//! in its order, and `workspace-switcher false` leaves the client with none.

use crate::screen_of;
use crate::support::native_plugin::{Gnoblin, Home, Launch, Prefix, Typist, wait_for_nodes};
use crate::support::{Mapper, Window, scene, snapshot};

use super::desktop_windows::{is_under, label_prop};
use super::native_workspaces::Panel;

/// The evdev code of the `1` key.
const KEY_1: u32 = 2;
/// The evdev code of the `2` key.
const KEY_2: u32 = 3;

/// The window of `app` as the compositor holds it, when it holds one.
fn window_of(session: &Gnoblin, app: &str) -> Option<Window> {
    scene(&session.ipc()).into_iter().find(|window| window.app_id == app)
}

/// Whether the tree holds a buffer under the window `window` that shows `text` (the window-frames plugin's titlebar: its `label` is the
/// window's title).
fn draws_under(nodes: &[gnoblin_proto::tree::snapshot_node::Properties], window: u64, text: &str) -> bool {
    nodes
        .iter()
        .any(|node| node.class == "buffer" && label_prop(node) == text && is_under(nodes, node, window))
}

/// Whether no window node of `app` is shown: its `visible` is false (true is the default and is not carried).
fn hidden(session: &Gnoblin, app: &str) -> bool {
    !snapshot(&session.ipc())
        .iter()
        .filter(|node| node.class == "window" && node.app_id == app)
        .any(|node| node.props.iter().all(|prop| prop.key != "visible" || prop.value_bool))
}

#[test]
fn with_no_plugin_named_the_session_runs_every_bundled_plugin() {
    let prefix = Prefix::new();
    let bundled = prefix.install_bundled();
    let mut session = Gnoblin::launch(Home::new(), Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    // Every bundled plugin runs from the prefix's plugin directory, in bundled order; media-keys is the last that runs with no
    // section (the opt-in wallpaper and night-light come after it in the bundled list and stay off).
    let last = session.wait_log("the last bundled plugin runs", |line| {
        line.contains("the plugin media-keys runs from ")
    });
    let media_keys = bundled
        .iter()
        .find(|path| path.ends_with("libmedia_keys.so"))
        .expect("media-keys is bundled");
    assert!(last.text.contains(&media_keys.display().to_string()), "{}", last.text);

    // No configuration declares a workspace, so there is none: the ext-workspace client is told of none (std's internal desk, where
    // the windows go, is named nowhere).
    let mut panel = Panel::connect(&session.wayland());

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

    // Super+2 names no workspace: nothing switches and the window stays shown.
    let mut keys = Typist::connect(&session.wayland());
    keys.super_plus(KEY_2);
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(
        !hidden(&session, "framed"),
        "Super+2 switched to a workspace no configuration declared"
    );
    assert!(panel.workspaces().is_empty(), "{:?}", panel.workspaces());
    assert!(panel.active().is_empty(), "{:?}", panel.active());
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

/// The autostart entries of `config.kdl` start with a session that runs the bundled plugins (the `autostart` plugin reads its
/// block), and an entry added to the file while the session runs starts too.
#[test]
fn the_autostart_entries_of_config_kdl_start_under_the_bundled_plugins() {
    let prefix = Prefix::new();
    prefix.install_bundled();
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

/// `config.kdl` with one autostart entry that adds a line to `runs` each time it runs, and `extra`.
fn counting_config(runs: &std::path::Path, extra: &str) -> String {
    format!(
        "autostart {{\n    welcome {{\n        command \"sh\" \"-c\" \"echo run >> {}\"\n    }}\n}}\n{extra}",
        runs.display()
    )
}

#[test]
fn an_autostart_entry_runs_once_per_session_and_a_save_does_not_start_it_again() {
    // gnoblin-39vp: after the autostart terminal was closed, saving config.kdl (an appearance change) started it again.
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    let runs = home.root().join("fixture").join("runs");
    home.write("config/gnoblin/config.kdl", &counting_config(&runs, ""));
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    // `sh` appends its line and ends at once.
    session.wait_for("the autostart entry ran", |_| {
        std::fs::read_to_string(&runs).is_ok_and(|text| text.lines().count() == 1)
    });
    std::thread::sleep(std::time::Duration::from_millis(500));
    let accepted = |session: &Gnoblin| {
        session
            .log()
            .iter()
            .filter(|line| line.text.contains("[guardian] configuration revision") && line.text.contains(" accepted"))
            .count()
    };
    let before = accepted(&session);
    session.home().write(
        "config/gnoblin/config.kdl",
        &counting_config(&runs, "appearance {\n    accent \"red\"\n}\n"),
    );
    session.wait_for("the guardian accepts the saved configuration", |session| {
        accepted(session) > before
    });
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert_eq!(
        std::fs::read_to_string(&runs).expect("the runs").lines().count(),
        1,
        "the save started the entry again:\n{}",
        session.log_text()
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// The descriptors of the process at `proc` (`/proc/<pid>`), as `(number, target)`, once they have settled.
///
/// A program read just after its `exec` is still being loaded: the dynamic loader opens a library (`libc.so.6`) as
/// descriptor 3 and closes it again, and a read can catch it, or catch its number with the file already gone. What the
/// program inherited stays open, so the list is read until two reads agree and every entry still resolves.
fn settled_descriptors(proc: &std::path::Path) -> Vec<(u32, String)> {
    let read = || -> Vec<(u32, Option<String>)> {
        let mut descriptors: Vec<_> = std::fs::read_dir(proc.join("fd"))
            .expect("the probe's descriptors")
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let number = entry.file_name().to_str()?.parse().ok()?;
                let target = std::fs::read_link(entry.path())
                    .ok()
                    .map(|target| target.display().to_string());
                Some((number, target))
            })
            .collect();
        descriptors.sort();
        descriptors
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut last = read();
    loop {
        std::thread::sleep(std::time::Duration::from_millis(50));
        let now = read();
        let resolved = now.iter().all(|(_, target)| target.is_some());
        if (resolved && now == last) || std::time::Instant::now() > deadline {
            return now
                .into_iter()
                .map(|(number, target)| (number, target.unwrap_or_else(|| "?".to_owned())))
                .collect();
        }
        last = now;
    }
}

/// An autostart program is an ordinary application of the session: it gets the session's display, not the display of whatever
/// started the session, and only its standard streams: no report pipe, no privileged connection and no variable that names one.
#[test]
fn an_autostart_program_gets_the_session_display_and_no_descriptor_of_the_session() {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    home.write(
        "config/gnoblin/config.kdl",
        "autostart {\n    probe {\n        command \"sleep\" \"30\"\n    }\n}\n",
    );
    // The X server of the host this session was started from, which a program of the session must not reach.
    let launch = Launch::guardian(&[])
        .with_binary(prefix.binary())
        .with_env("DISPLAY", ":4242");
    let mut session = Gnoblin::launch(home, launch);
    session.wait_serving();
    let started = session.wait_log("the probe starts", |line| line.contains("autostart: started probe ("));
    let pid: u32 = started
        .text
        .rsplit_once("pid ")
        .and_then(|(_, rest)| rest.split(')').next())
        .and_then(|number| number.parse().ok())
        .unwrap_or_else(|| panic!("no pid in {:?}", started.text));
    let proc = std::path::PathBuf::from(format!("/proc/{pid}"));
    let environ = std::fs::read(proc.join("environ")).expect("the probe's environment");
    let environment: std::collections::BTreeMap<String, String> = environ
        .split(|byte| *byte == 0)
        .filter_map(|entry| {
            String::from_utf8_lossy(entry)
                .split_once('=')
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
        })
        .collect();
    let descriptors = settled_descriptors(&proc);
    // The probe is stopped here so a failed assertion below leaves nothing running.
    let _ = std::process::Command::new("kill").arg(pid.to_string()).status();

    let numbers: Vec<u32> = descriptors.iter().map(|(number, _)| *number).collect();
    assert_eq!(
        numbers,
        [0, 1, 2],
        "the probe holds only its standard streams: {descriptors:?}"
    );
    let display = session.wayland();
    assert_eq!(
        environment.get("WAYLAND_DISPLAY").map(String::as_str),
        display.file_name().and_then(|name| name.to_str()),
        "the probe reaches the session's display: {environment:?}"
    );
    // The host's X server is not passed on: the probe has the session's own `DISPLAY` once its X server is ready, else none.
    assert_ne!(
        environment.get("DISPLAY").map(String::as_str),
        Some(":4242"),
        "{environment:?}"
    );
    for variable in [
        "GNOBLIN_READY_FD",
        "GNOBLIN_IPC_FD",
        "GNOBLIN_IPC_CONTROL_FD",
        "WAYLAND_SOCKET",
    ] {
        assert!(
            !environment.contains_key(variable),
            "{variable} names a descriptor of the session: {environment:?}"
        );
    }
}

/// A configuration that declares three workspaces with names.
const DECLARED: &str = r#"workspace-switcher {
    workspace "main" { name "Main" }
    workspace "web" { name "Web" }
    workspace "code" { name "Code" }
}
"#;

#[test]
fn the_desktop_has_the_workspaces_the_configuration_declares() {
    // E2E E3: the config's Main/Web/Code were shown nowhere; the desktop always made `1` to `4`.
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    home.write("config/gnoblin/config.kdl", DECLARED);
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    // A bundled plugin with a section loads after the ones without: with its block, `workspace-switcher` runs after `media-keys`.
    for plugin in ["media-keys", "workspace-switcher"] {
        session.wait_log(&format!("the plugin {plugin} runs"), |line| {
            line.contains(&format!("the plugin {plugin} runs from "))
        });
    }
    let mut panel = Panel::connect(&session.wayland());
    session.wait_for("the configuration's workspaces are listed", |_| {
        panel.workspaces() == ["main", "web", "code"]
    });
    // Super+2 shows the second declared workspace: the desktop's own list is the configuration's, not one the compositor serves while
    // the desktop names none.
    let mut keys = Typist::connect(&session.wayland());
    keys.super_plus(KEY_2);
    session.wait_for("Super+2 shows web", |_| panel.active() == ["web"]);
    assert_eq!(panel.workspaces(), ["main", "web", "code"]);
    assert_eq!(panel.names(), ["Main", "Web", "Code"]);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_declared_workspace_named_desktop_is_listed_and_takes_the_windows() {
    // gnoblin-32it: std's internal placeholder had the id `desktop`, so the switcher found it, adopted it and it was never listed: the
    // list was `web` alone. The placeholder's id is one config cannot name, and a declared `desktop` is an ordinary workspace.
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    home.write(
        "config/gnoblin/config.kdl",
        "workspace-switcher {\n    workspace \"desktop\" { }\n    workspace \"web\" { }\n}\n",
    );
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    for plugin in ["media-keys", "workspace-switcher"] {
        session.wait_log(&format!("the plugin {plugin} runs"), |line| {
            line.contains(&format!("the plugin {plugin} runs from "))
        });
    }
    let mut panel = Panel::connect(&session.wayland());
    session.wait_for("desktop and web are listed, desktop active", |_| {
        panel.workspaces() == ["desktop", "web"] && panel.active() == ["desktop"]
    });
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("plain", "Plain");
    session.wait_for("the window is shown on desktop", |session| {
        window_of(session, "plain").is_some() && !hidden(session, "plain")
    });
    // The window is on `desktop`: showing `web` hides it, showing `desktop` again brings it back.
    let mut keys = Typist::connect(&session.wayland());
    keys.super_plus(KEY_2);
    session.wait_for("Super+2 shows web and hides the window", |session| {
        panel.active() == ["web"] && hidden(session, "plain")
    });
    keys.super_plus(KEY_1);
    session.wait_for("Super+1 shows desktop and the window", |session| {
        panel.active() == ["desktop"] && !hidden(session, "plain")
    });
    assert_eq!(panel.workspaces(), ["desktop", "web"]);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn bare_workspace_lines_are_all_listed_and_replace_the_list_of_a_drop_in_written_before() {
    // gnoblin-d0od: the merge kept only the last of two bare `workspace` lines, so `a` was lost and the plugin asked for braces. Now
    // the lines one file writes are a list, and those after the `include` replace the drop-in's list whole.
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    home.write(
        "config/gnoblin/workspaces.kdl",
        "workspace-switcher {\n    workspace \"x\"\n    workspace \"y\"\n}\n",
    );
    home.write(
        "config/gnoblin/config.kdl",
        "include \"workspaces.kdl\"\nworkspace-switcher {\n    workspace \"a\"\n    workspace \"b\"\n}\n",
    );
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    for plugin in ["media-keys", "workspace-switcher"] {
        session.wait_log(&format!("the plugin {plugin} runs"), |line| {
            line.contains(&format!("the plugin {plugin} runs from "))
        });
    }
    let mut panel = Panel::connect(&session.wayland());
    session.wait_for("a and b are listed", |_| panel.workspaces() == ["a", "b"]);
    let mut keys = Typist::connect(&session.wayland());
    keys.super_plus(KEY_2);
    session.wait_for("Super+2 shows b", |_| panel.active() == ["b"]);
    assert_eq!(panel.workspaces(), ["a", "b"]);
    let log = session.log_text();
    assert!(
        !log.contains("config.kdl:3") && !log.contains("config.kdl:4"),
        "no problem with the bare lines: {log}"
    );
    assert!(session.exited().is_none(), "{log}");
}

/// With `workspace-switcher false` nothing declares a workspace: an ext-workspace client is told of none, though a window opens and
/// is placed (std keeps its internal desk as the container, named nowhere).
#[test]
fn with_the_workspace_switcher_off_a_client_sees_no_workspace() {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    home.write("config/gnoblin/config.kdl", "workspace-switcher false\n");
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    session.wait_log("the plugin media-keys runs", |line| {
        line.contains("the plugin media-keys runs from ")
    });
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("plain", "Plain");
    session.wait_for("the window is in the tree", |session| {
        window_of(session, "plain").is_some()
    });
    let mut panel = Panel::connect(&session.wayland());
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(panel.workspaces().is_empty(), "{:?}", panel.workspaces());
    assert!(panel.active().is_empty(), "{:?}", panel.active());
    assert!(
        !session.log_text().contains("the plugin workspace-switcher runs"),
        "{}",
        session.log_text()
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// How long the `autostart` plugin holds an entry for a display (`X11_WAIT` in `plugins/autostart`).
const DISPLAY_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// What an autostart entry of a session of the bundled plugins is given for X11, with the `PATH` `path` makes under the home's
/// root and an X server of the host (`:4242`) in the environment the session starts from: the `DISPLAY` the entry got (empty for
/// none) and how long after the `autostart` plugin started the entry started.
fn autostart_display(path: impl FnOnce(&std::path::Path) -> String) -> (Gnoblin, String, std::time::Duration) {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    let marker = home.root().join("display");
    let part = home.root().join("display.part");
    home.write(
        "config/gnoblin/config.kdl",
        &format!(
            "autostart {{\n    probe {{\n        command \"/bin/sh\" \"-c\" \"printf %s \\\"${{DISPLAY-}}\\\" > '{}' && mv '{}' '{}'\"\n    }}\n}}\n",
            part.display(),
            part.display(),
            marker.display()
        ),
    );
    let path = path(home.root());
    let launch = Launch::guardian(&[])
        .with_binary(prefix.binary())
        .with_env("PATH", &path)
        .with_env("DISPLAY", ":4242");
    let mut session = Gnoblin::launch(home, launch);
    session.wait_serving();
    let accepted = session.wait_log("the autostart plugin runs", |line| {
        line.contains("the plugin autostart runs from")
    });
    let started = session.wait_log("the probe starts", |line| line.contains("autostart: started probe ("));
    session.wait_for("the probe wrote its DISPLAY", |_| marker.exists());
    let display = std::fs::read_to_string(&marker).expect("the probe's DISPLAY");
    assert!(
        !session.log_text().contains("starts without DISPLAY"),
        "the probe was held until DISPLAY_WAIT ran out: {}",
        session.log_text()
    );
    (session, display, started.at.saturating_duration_since(accepted.at))
}

/// A `PATH` of a directory that links every program of `/usr/bin` and `/bin` but `Xwayland`, made under `root`.
fn path_without_xwayland(root: &std::path::Path) -> String {
    let directory = root.join("no-xwayland");
    std::fs::create_dir_all(&directory).expect("the directory");
    for system in ["/usr/bin", "/bin"] {
        for entry in std::fs::read_dir(system)
            .expect("the system's programs")
            .filter_map(Result::ok)
        {
            let name = entry.file_name();
            let link = directory.join(&name);
            if name != "Xwayland" && std::fs::symlink_metadata(&link).is_err() {
                std::os::unix::fs::symlink(entry.path(), link).expect("a link");
            }
        }
    }
    directory.display().to_string()
}

/// The session's `PATH` when an `Xwayland` is on it, else none.
fn path_with_xwayland() -> Option<String> {
    let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
    std::env::split_paths(&path)
        .any(|dir| dir.join("Xwayland").is_file())
        .then_some(path)
}

/// With an Xwayland on `PATH` that runs, an autostart entry waits for the session's X server and is given its `DISPLAY`, not the
/// host's.
#[test]
fn with_xwayland_an_autostart_entry_gets_the_session_display() {
    let Some(path) = path_with_xwayland() else {
        eprintln!("skipping: no `Xwayland` is on PATH, so there is no session X server to wait for (install xwayland)");
        return;
    };
    let (mut session, display, _) = autostart_display(|_| path);
    let number = display.strip_prefix(':').and_then(|number| number.parse::<u32>().ok());
    assert!(
        number.is_some() && display != ":4242",
        "the probe got {display:?}, not the session's display: {}",
        session.log_text()
    );
    // The session's X server listens on that display.
    let socket = format!("/tmp/.X11-unix/X{}", number.unwrap_or_default());
    assert!(
        std::path::Path::new(&socket).exists(),
        "no X server listens on {display} ({socket}): {}",
        session.log_text()
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// With no Xwayland on `PATH` there is no X11, so an autostart entry starts at once, without `DISPLAY`.
#[test]
fn without_xwayland_an_autostart_entry_starts_at_once_without_display() {
    let (mut session, display, waited) = autostart_display(path_without_xwayland);
    assert_eq!(display, "", "{}", session.log_text());
    assert!(
        waited < DISPLAY_WAIT / 2,
        "the probe started {waited:?} after the configuration was accepted"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// With an Xwayland that fails, the compositor reports X11 off, so an autostart entry starts promptly, without `DISPLAY`, well
/// before `DISPLAY_WAIT` runs out.
#[test]
fn with_a_failing_xwayland_an_autostart_entry_starts_promptly_without_display() {
    let (mut session, display, waited) = autostart_display(|root| {
        // It answers `-help` as a current Xwayland does, so the session starts it, and then exits 1.
        let directory = root.join("failing-xwayland");
        std::fs::create_dir_all(&directory).expect("the directory");
        let binary = directory.join("Xwayland");
        std::fs::write(
            &binary,
            "#!/bin/sh\ncase \"$1\" in -help) echo '-byteswappedclients'; exit 0;; esac\nexit 1\n",
        )
        .expect("the fake Xwayland");
        std::fs::set_permissions(&binary, std::os::unix::fs::PermissionsExt::from_mode(0o755)).expect("its mode");
        format!("{}:{}", directory.display(), path_without_xwayland(root))
    });
    assert_eq!(display, "", "{}", session.log_text());
    assert!(
        waited < DISPLAY_WAIT / 2,
        "the probe started {waited:?} after the configuration was accepted"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Whether some buffer of the tree shows exactly `text` (its `label`).
fn paints(session: &Gnoblin, text: &str) -> bool {
    snapshot(&session.ipc())
        .iter()
        .any(|node| node.class == "buffer" && label_prop(node) == text)
}

/// With `notifications.server "auto"` (the default) the bundled plugins serve `org.freedesktop.Notifications`, so a notification an
/// application sends over D-Bus is shown: a toast that paints its application, summary and body, which then removes itself.
#[test]
fn the_bundled_plugins_serve_notifications_and_show_each_in_a_toast() {
    use futures_lite::future::block_on;
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    const NAME: &str = "org.freedesktop.Notifications";
    let bus = gnoblin_service_testkit::Bus::start();
    let prefix = Prefix::new();
    prefix.install_bundled();
    let launch = Launch::guardian(&[])
        .with_binary(prefix.binary())
        .with_env("DBUS_SESSION_BUS_ADDRESS", bus.address());
    let mut session = Gnoblin::launch(Home::new(), launch);
    session.wait_serving();

    let connection =
        block_on(zbus::connection::Builder::address(bus.address()).build()).expect("the private bus is up");
    let owned = || {
        block_on(async {
            zbus::fdo::DBusProxy::new(&connection)
                .await
                .expect("the bus proxy")
                .name_has_owner(NAME.try_into().expect("a name"))
                .await
                .expect("the bus answers")
        })
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while !owned() {
        assert!(
            Instant::now() < deadline,
            "the bundled plugins never served {NAME}: {}",
            session.log_text()
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    let id: u32 = block_on(async {
        zbus::Proxy::new(&connection, NAME, "/org/freedesktop/Notifications", NAME)
            .await
            .expect("a proxy")
            .call(
                "Notify",
                &(
                    "Client",
                    0_u32,
                    "dialog-information",
                    "Hello",
                    "a body",
                    Vec::<&str>::new(),
                    HashMap::<&str, zbus::Variant<'_>>::new(),
                    -1_i32,
                ),
            )
            .await
            .expect("Notify")
    });
    assert_ne!(id, 0, "Notify gives an id");
    session.wait_for("the notification is shown in a toast", |session| {
        paints(session, "Client: Hello — a body")
    });
    session.wait_for("the toast removes itself", |session| {
        !paints(session, "Client: Hello — a body")
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// The one directory of records the `autostart` plugin keeps for the session under `runtime` (`gnoblin/autostart/<session id>`).
fn session_records(session: &mut Gnoblin, runtime: &std::path::Path) -> std::path::PathBuf {
    let records = runtime.join("gnoblin").join("autostart");
    session.wait_for("the plugin keeps a record directory for the session", |_| {
        std::fs::read_dir(&records).is_ok_and(|entries| entries.count() == 1)
    });
    std::fs::read_dir(&records)
        .expect("the records")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .next()
        .expect("the session's directory")
}

/// How many lines of the session's log contain `text`.
fn count(session: &Gnoblin, text: &str) -> usize {
    session.log().iter().filter(|line| line.text.contains(text)).count()
}

/// Main 2026-12-06: an entry runs at most once in the session. Its record is written before its program starts, so a plugin
/// that stops between the two leaves the entry recorded and not run. The boundary: the record is there and nothing ran; the
/// plugin starts again (turned off and on); the entry does not run, and the log names it. An entry that ran and ended is not
/// run again either, and is named too.
#[test]
fn an_entry_recorded_but_never_started_does_not_run_when_the_plugin_starts_again_and_the_log_names_it() {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    let runtime = home.root().to_path_buf();
    let fixture = home.root().join("fixture");
    std::fs::create_dir_all(&fixture).expect("the fixture directory");
    let runs = fixture.join("runs");
    let release = fixture.join("release");
    let lost = fixture.join("lost");
    // `first` runs until the test releases it: the plugin reads the program's start time after it spawns it, and a program that
    // has ended by then is never seen running, so its record would keep `-` for ever.
    let config = |second: bool| {
        let mut text = format!(
            "autostart {{\n    first command=\"sh -c 'echo run >> {}; while [ ! -e {} ]; do sleep 0.05; done'\"\n",
            runs.display(),
            release.display()
        );
        if second {
            text.push_str(&format!("    second command=\"touch {}\"\n", lost.display()));
        }
        text.push_str("}\n");
        text
    };
    home.write("config/gnoblin/config.kdl", &config(false));
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    session.wait_for("the first entry ran", |_| {
        std::fs::read_to_string(&runs).is_ok_and(|text| text.lines().count() == 1)
    });
    let records = session_records(&mut session, &runtime);
    session.wait_for("the first entry's record names its program", |_| {
        std::fs::read(records.join("first")).is_ok_and(|bytes| !bytes.starts_with(b"-\n"))
    });

    // The program ends once released, and its group is gone before the plugin starts again.
    let recorded = std::fs::read_to_string(records.join("first")).expect("the record");
    let pid = recorded
        .split_whitespace()
        .next()
        .expect("the program's pid")
        .to_owned();
    std::fs::write(&release, "").expect("the release");
    session.wait_for("the first entry's program has ended", |_| {
        !std::path::Path::new("/proc").join(&pid).exists()
    });

    // `second` as a plugin that stopped after writing the record and before starting the program leaves it.
    let mut record = b"-\n".to_vec();
    for word in ["touch", lost.to_str().expect("a path")] {
        record.extend_from_slice(word.as_bytes());
        record.push(0);
    }
    std::fs::write(records.join("second"), record).expect("the record");

    // The plugin stops, then starts again with `second` listed.
    session.home().write("config/gnoblin/config.kdl", "autostart false\n");
    session.wait_log("the plugin stops", |line| line.contains("the plugin autostart stopped"));
    session.home().write("config/gnoblin/config.kdl", &config(true));
    session.wait_for("the plugin starts again", |session| {
        count(session, "the plugin autostart runs from") >= 2
    });
    session.wait_log("the log names the entry recorded but never started", |line| {
        line.contains("autostart: second was due to start earlier in this session")
            && line.contains("it does not start again this session")
    });
    session.wait_log("the log names the entry that ran and ended", |line| {
        line.contains("autostart: first ran earlier in this session and has ended")
    });
    std::thread::sleep(std::time::Duration::from_secs(1));
    assert!(!lost.exists(), "the recorded entry ran:\n{}", session.log_text());
    assert_eq!(
        std::fs::read_to_string(&runs).expect("the runs").lines().count(),
        1,
        "the entry that ran ran again:\n{}",
        session.log_text()
    );
    assert_eq!(
        count(&session, "autostart: started second"),
        0,
        "{}",
        session.log_text()
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Makes `fsync` and `fdatasync` fail with `EIO` on this thread and in every process it starts from now on, with a seccomp filter.
/// The test's other threads keep flushing. The filter tests the call's number only, which a test needs: it is not a sandbox.
#[allow(unsafe_code)]
fn refuse_flushes() {
    use libc::{
        BPF_ABS, BPF_JEQ, BPF_JMP, BPF_K, BPF_LD, BPF_RET, BPF_W, SECCOMP_RET_ALLOW, SECCOMP_RET_ERRNO, c_ulong,
        sock_filter, sock_fprog,
    };
    let op = |code: u32| u16::try_from(code).expect("a filter instruction");
    let returns = |value: u32| sock_filter {
        code: op(BPF_RET | BPF_K),
        jt: 0,
        jf: 0,
        k: value,
    };
    // The call's number is the first word of `struct seccomp_data`.
    let mut program = vec![sock_filter {
        code: op(BPF_LD | BPF_W | BPF_ABS),
        jt: 0,
        jf: 0,
        k: 0,
    }];
    for call in [libc::SYS_fsync, libc::SYS_fdatasync] {
        // That call fails, and any other goes on to the next test.
        program.push(sock_filter {
            code: op(BPF_JMP | BPF_JEQ | BPF_K),
            jt: 0,
            jf: 1,
            k: u32::try_from(call).expect("a system call number"),
        });
        program.push(returns(SECCOMP_RET_ERRNO | libc::EIO.unsigned_abs()));
    }
    program.push(returns(SECCOMP_RET_ALLOW));
    let filter = sock_fprog {
        len: u16::try_from(program.len()).expect("a short filter"),
        filter: program.as_mut_ptr(),
    };
    let (zero, one, mode): (c_ulong, c_ulong, c_ulong) = (0, 1, c_ulong::from(libc::SECCOMP_MODE_FILTER));
    // SAFETY: both calls read only their arguments, and the kernel copies the filter before `prctl` returns.
    let installed = unsafe {
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, one, zero, zero, zero) == 0
            && libc::prctl(libc::PR_SET_SECCOMP, mode, std::ptr::from_ref(&filter)) == 0
    };
    assert!(
        installed,
        "the seccomp filter is installed: {}",
        std::io::Error::last_os_error()
    );
}

/// The plugin flushed each record to the disk, on the thread that runs every plugin's callbacks. Beside a busy disk the two flushes
/// of an entry held that thread for seconds: no plugin ran meanwhile, and past 5 s the compositor detached every plugin as hung, so
/// an X11 window opened then never got its titlebar. A record only has to outlive the plugin, not the machine, so it is written without a flush: here no
/// process of the session can flush, and the entry is recorded before it starts all the same.
#[test]
fn an_autostart_entry_is_recorded_without_a_flush_to_the_disk() {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    let runtime = home.root().to_path_buf();
    let ran = home.root().join("fixture").join("welcome");
    home.write("config/gnoblin/config.kdl", &autostart_config(&[("welcome", &ran)]));
    let launch = Launch::guardian(&[]).with_binary(prefix.binary());
    // The session's processes keep the filter of the thread that starts them.
    let mut session = std::thread::spawn(move || {
        refuse_flushes();
        Gnoblin::launch(home, launch)
    })
    .join()
    .expect("the session starts");
    session.wait_serving();
    // The plugin writes the record, then starts the program and logs it.
    session.wait_log("the entry starts", |line| line.contains("autostart: started welcome"));
    assert_eq!(
        count(&session, "autostart: welcome is not recorded"),
        0,
        "{}",
        session.log_text()
    );
    let records = session_records(&mut session, &runtime);
    let record = std::fs::read(records.join("welcome")).expect("the entry's record");
    assert!(
        record.ends_with(format!("touch\0{}\0", ran.display()).as_bytes()),
        "the record holds the entry's command: {:?}",
        String::from_utf8_lossy(&record)
    );
    session.wait_for("the entry ran", |_| ran.exists());
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// An entry taken out of the block has its program stopped: `SIGTERM` to its group, and `SIGKILL` two seconds later to a program
/// that ignores it. Its record goes, so listing it again starts it again.
#[test]
fn an_entry_taken_out_is_stopped_killed_after_two_seconds_if_it_ignores_term_and_starts_again_when_listed_again() {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    let fixture = home.root().join("fixture");
    std::fs::create_dir_all(&fixture).expect("the fixture directory");
    let runs = fixture.join("runs");
    let stubborn = format!(
        "autostart {{\n    stubborn command=\"sh -c 'trap \\\"\\\" TERM; echo run >> {}; while :; do sleep 0.1; done'\"\n}}\n",
        runs.display()
    );
    home.write("config/gnoblin/config.kdl", &stubborn);
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    let started = session.wait_log("the entry starts", |line| {
        line.contains("autostart: started stubborn (")
    });
    let pid: i32 = started
        .text
        .rsplit_once("pid ")
        .and_then(|(_, rest)| rest.split(')').next())
        .and_then(|number| number.parse().ok())
        .unwrap_or_else(|| panic!("no pid in {:?}", started.text));
    session.wait_for("the entry ran", |_| runs.exists());

    session.home().write("config/gnoblin/config.kdl", "autostart {\n}\n");
    let stopping = session.wait_log("the plugin stops the entry", |line| {
        line.contains("autostart: stopping stubborn; the configuration no longer starts it")
    });
    let killing = session.wait_log("the entry ignores SIGTERM and is killed", |line| {
        line.contains("autostart: stubborn did not stop within 2000 ms; killing it")
    });
    let waited = killing.at.saturating_duration_since(stopping.at);
    assert!(
        waited >= std::time::Duration::from_millis(1900) && waited < std::time::Duration::from_secs(4),
        "SIGKILL came {waited:?} after SIGTERM"
    );
    session.wait_for("the program is gone", |_| {
        !std::path::Path::new(&format!("/proc/{pid}")).exists()
            || std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| stat.contains(") Z "))
    });

    session.home().write("config/gnoblin/config.kdl", &stubborn);
    session.wait_for("listed again, the entry starts again", |session| {
        count(session, "autostart: started stubborn (") == 2
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}
