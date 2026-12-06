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
    // Every bundled plugin runs from the prefix's plugin directory, in bundled order; media-keys is the last.
    let last = session.wait_log("the last bundled plugin runs", |line| {
        line.contains("the plugin media-keys runs from ")
    });
    assert!(
        last.text
            .contains(&bundled.last().expect("a bundled plugin").display().to_string()),
        "{}",
        last.text
    );

    // No configuration declares a workspace, so there is none: the ext-workspace client is told of none (std's internal desk, where
    // the windows go, is named nowhere).
    let mut panel = Panel::connect(&session.wayland_privileged());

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

/// The autostart entries of `config.kdl` start with a session that runs the bundled plugins, which commit no document of their own,
/// and an entry added to the file while the session runs starts too: the compositor, which reads the file, tells the guardian each
/// document it accepts.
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
    let started = session.wait_log("the probe starts", |line| line.contains("[guardian] started probe ("));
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
    let mut descriptors: Vec<(u32, String)> = std::fs::read_dir(proc.join("fd"))
        .expect("the probe's descriptors")
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let number = entry.file_name().to_str()?.parse().ok()?;
            let target = std::fs::read_link(entry.path()).map_or_else(|_| "?".to_owned(), |t| t.display().to_string());
            Some((number, target))
        })
        .collect();
    descriptors.sort();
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
    let mut panel = Panel::connect(&session.wayland_privileged());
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
    let mut panel = Panel::connect(&session.wayland_privileged());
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
    let mut panel = Panel::connect(&session.wayland_privileged());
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

/// How long the guardian holds an autostart entry for a display (`DISPLAY_WAIT` in `gnoblin-session`).
const DISPLAY_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// What an autostart entry of a session of the bundled plugins is given for X11, with the `PATH` `path` makes under the home's
/// root and an X server of the host (`:4242`) in the environment the session starts from: the `DISPLAY` the entry got (empty for
/// none) and how long after the guardian accepted the configuration the entry started.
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
    let accepted = session.wait_log("the guardian accepts the configuration", |line| {
        line.contains("[guardian] configuration revision 0 accepted")
    });
    let started = session.wait_log("the probe starts", |line| line.contains("[guardian] started probe ("));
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
            if name != "Xwayland" && !link.exists() {
                std::os::unix::fs::symlink(entry.path(), link).expect("a link");
            }
        }
    }
    directory.display().to_string()
}

/// With an Xwayland on `PATH` that runs, an autostart entry waits for the session's X server and is given its `DISPLAY`, not the
/// host's.
#[test]
fn with_xwayland_an_autostart_entry_gets_the_session_display() {
    let (mut session, display, _) = autostart_display(|_| {
        format!(
            "/home/node/xwl-e2efix/root/usr/bin:{}",
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned())
        )
    });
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
