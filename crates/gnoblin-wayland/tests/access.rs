//! `wp_security_context_v1` and the per-client access policy, from both sides of the
//! socket.
//!
//! The rule is sway's: a connection on the session socket sees every global the session
//! enabled, and a connection inside an application sandbox sees the fail-closed list of
//! ordinary protocols. That is only provable with two connections, so each test connects
//! real clients on real sockets and asks what the registry answered.

use gnoblin_wayland_testkit::session;

use std::os::fd::AsFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use gnoblin_wayland::{HookOwner, PluginHooks, ProtocolHandler, ProtocolMessage};
use session::{Client, Session};
use wayland_protocols::wp::security_context::v1::client::{wp_security_context_manager_v1, wp_security_context_v1};

/// The globals that act on other clients or on the whole session: every connection on the session socket sees them,
/// and no sandboxed one does.
const PRIVILEGED: &[&str] = &[
    "zwlr_layer_shell_v1",
    "zwlr_foreign_toplevel_manager_v1",
    "ext_foreign_toplevel_list_v1",
    "ext_data_control_manager_v1",
    "zwlr_data_control_manager_v1",
    "zwlr_gamma_control_manager_v1",
    "zwlr_output_power_manager_v1",
    "zwlr_virtual_pointer_manager_v1",
    "ext_workspace_manager_v1",
];

/// The globals every application needs, so a test can tell "denied" from "broken".
const ORDINARY: &[&str] = &[
    "wl_compositor",
    "wl_shm",
    "wl_seat",
    "wl_data_device_manager",
    "xdg_wm_base",
    "xdg_activation_v1",
];

/// Binds the security-context manager on a connection that may create sandboxes.
fn sandbox_manager(client: &mut Client) -> wp_security_context_manager_v1::WpSecurityContextManagerV1 {
    client
        .globals
        .bind(&client.qh, 1..=1, ())
        .expect("a connection that is not already sandboxed may create one")
}

/// Creates an application sandbox and returns the socket inside it.
///
/// The compositor is handed a listening socket through the protocol and then accepts
/// the connections that arrive on it, so the socket path is the test's own endpoint for
/// the sandboxed client.
fn create_sandbox(
    plugin: &mut Client,
    directory: &tempfile::TempDir,
) -> (
    PathBuf,
    wp_security_context_v1::WpSecurityContextV1,
    std::io::PipeWriter,
) {
    let path = directory.path().join("wayland-0-sandbox.sock");
    let listener = UnixListener::bind(&path).expect("a sandbox listener");
    let (close_reader, close_writer) = std::io::pipe().expect("a pipe");
    let manager = sandbox_manager(plugin);
    let context = manager.create_listener(listener.as_fd(), close_reader.as_fd(), &plugin.qh, ());
    context.set_sandbox_engine("org.gnoblin.Test".to_owned());
    context.set_app_id("org.gnoblin.Sandboxed".to_owned());
    // The listener only exists once the context is committed: the protocol makes the
    // registration atomic so a half-built sandbox cannot be connected to.
    context.commit();
    plugin.roundtrip();
    // The close end is held for as long as the sandbox exists: closing it is how the
    // engine tells the compositor the sandbox is gone, and the compositor stops
    // accepting connections on that listener when it does.
    (path, context, close_writer)
}

/// Asserts that a sandboxed connection sees the ordinary globals and blur, and none of the session-wide ones.
fn assert_sandboxed(client: &Client, who: &str) {
    for interface in ORDINARY.iter().chain(&["ext_background_effect_manager_v1"]) {
        assert!(
            client.has_global(interface),
            "{who} needs {interface} to be a working client"
        );
    }
    for interface in PRIVILEGED.iter().chain(&[
        "zwlr_screencopy_manager_v1",
        "ext_session_lock_manager_v1",
        "wp_security_context_manager_v1",
    ]) {
        assert!(!client.has_global(interface), "{who} must not see {interface}");
    }
}

#[test]
fn a_sandboxed_client_sees_no_privileged_global() {
    let session = Session::start();
    session.run(|session| {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let mut engine = Client::connect(session.socket());
        let (sandbox_path, _context, _close) = create_sandbox(&mut engine, &directory);

        // The sandbox engine runs on the session socket and sees everything; what it creates does not.
        for interface in PRIVILEGED {
            assert!(engine.has_global(interface), "the session socket sees {interface}");
        }

        let mut sandboxed = Client::connect(Path::new(&sandbox_path));
        assert_sandboxed(&sandboxed, "a sandboxed client");

        // The marking is a policy, not a broken connection: the sandboxed client maps a
        // window and the session serves it like any other.
        let _window = sandboxed.map_window("org.gnoblin.Sandboxed", "Sandboxed");
        let observation = session.wait_for(|observation| observation.only().is_some_and(|window| window.mapped));
        assert_eq!(observation.only().expect("one window").app_id, "org.gnoblin.Sandboxed");
    });
}

#[test]
fn a_terminal_style_client_sees_every_enabled_global() {
    // Anything started from a terminal, autostart or a shortcut connects to WAYLAND_DISPLAY and is an ordinary
    // connection: as on sway, it sees screencopy, layer-shell and data-control, and may create a sandbox.
    let session = Session::start();
    session.run(|session| {
        let terminal = Client::connect(session.socket());
        for interface in ORDINARY.iter().chain(PRIVILEGED).chain(&[
            "zwlr_screencopy_manager_v1",
            "ext_session_lock_manager_v1",
            "wp_security_context_manager_v1",
            "ext_background_effect_manager_v1",
        ]) {
            assert!(
                terminal.has_global(interface),
                "the session socket advertises {interface}"
            );
        }
    });
}

/// A plugin's protocol with one global, for the test that plugin-served globals pass the access decision.
const PLUGIN_PROTOCOL: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<protocol name="test_plugin_access">
  <interface name="test_plugin_access_manager_v1" version="1">
    <request name="destroy" type="destructor"/>
  </interface>
</protocol>"#;

/// A plugin that ignores every request.
struct Quiet;
impl ProtocolHandler for Quiet {
    fn message(&self, _: &ProtocolMessage<'_>) {}
}

#[test]
fn a_plugin_global_is_hidden_from_a_sandboxed_client() {
    let hooks = PluginHooks::new();
    let owner = HookOwner {
        generation: 1,
        plugin: "access-test".to_owned(),
        rank: 0,
        active: true,
    };
    hooks
        .serve_protocol(
            &owner,
            PLUGIN_PROTOCOL,
            "test_plugin_access_manager_v1",
            1,
            Box::new(Quiet),
        )
        .expect("the protocol is servable");
    let session = Session::start_with_hooks(hooks);
    session.run(|session| {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let mut engine = Client::connect(session.socket());
        assert!(
            engine.has_global("test_plugin_access_manager_v1"),
            "the session socket sees the plugin's global"
        );
        let (sandbox_path, _context, _close) = create_sandbox(&mut engine, &directory);
        let sandboxed = Client::connect(Path::new(&sandbox_path));
        assert!(sandboxed.has_global("wl_compositor"), "the sandbox is a working client");
        assert!(
            !sandboxed.has_global("test_plugin_access_manager_v1"),
            "a plugin's global is not on the sandbox list, so a sandbox does not see it"
        );
    });
}

#[test]
fn the_privileged_socket_is_owner_only() {
    // The socket is the one door a same-uid tool uses for screencopy, so its mode is
    // the contract: owner read and write, and nothing for the group or the world.
    let session = Session::start();
    session.run(|session| {
        let mode = std::fs::metadata(session.privileged_socket())
            .expect("the privileged socket exists")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the privileged socket must be owner-only");
    });
}

#[test]
fn a_disabled_protocol_is_advertised_to_nobody() {
    let mut protocols = gnoblin_config::Protocols::default();
    protocols.toggles.insert(gnoblin_config::Protocol::WlrLayerShell, false);
    let session = Session::start_with(protocols);
    session.run(|session| {
        let application = Client::connect(session.socket());
        assert!(
            !application.has_global("zwlr_layer_shell_v1"),
            "the configuration gate comes before the roster's: nobody sees it"
        );
        assert!(
            application.has_global("zwlr_foreign_toplevel_manager_v1"),
            "and every other protocol is untouched"
        );
    });
}

#[test]
fn a_sandboxed_client_still_uses_the_ordinary_clipboard() {
    let session = Session::start();
    session.run(|session| {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let mut engine = Client::connect(session.socket());
        let (sandbox_path, _context, _close) = create_sandbox(&mut engine, &directory);
        let mut sandboxed = Client::connect(Path::new(&sandbox_path));

        // The sandbox flag denies the *managers*, not the clipboard an application
        // needs: `wl_data_device_manager` and the primary selection stay.
        assert!(sandboxed.has_global("wl_data_device_manager"));
        assert!(sandboxed.has_global("zwp_primary_selection_device_manager_v1"));
        let manager: wayland_client::protocol::wl_data_device_manager::WlDataDeviceManager = sandboxed
            .globals
            .bind(&sandboxed.qh, 1..=3, ())
            .expect("and binding it works");
        let _device = manager.get_data_device(&sandboxed.seat, &sandboxed.qh, ());
        sandboxed.roundtrip();

        for interface in PRIVILEGED {
            assert!(
                !sandboxed.has_global(interface),
                "the manager {interface} is not part of the sandbox's registry"
            );
        }
    });
}

/// How long the watchdog gives the filter round trip before it calls a deadlock.
const DEADLOCK_WATCHDOG: std::time::Duration = std::time::Duration::from_secs(5);

/// A registry round trip over the access filters completes instead of deadlocking.
///
/// Every global a connection may not see is decided by a `can_view` filter, and that filter
/// runs while the backend holds the connection's own state locked. A policy that answers by
/// asking the backend about the client — credentials, a resource lookup — would re-enter
/// that lock and stop the loop for every connection on it, with no error and no timeout:
/// the suite would hang instead of failing. It cannot be provoked from the policy's side,
/// so the guard is the clock: the round trip below has five seconds, and a run that spends
/// them is reported as a deadlock.
///
/// The watchdog aborts the process because nothing else can undo a deadlock: the loop is
/// inside a `dispatch` that will never return, so no stop request and no thread join can
/// reach it. The message names the deadlock before the abort, so a failing run says what
/// happened rather than merely vanishing.
#[test]
fn a_filtered_registry_round_trip_does_not_deadlock() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let session = Session::start();
    session.run(|session| {
        let finished = Arc::new(AtomicBool::new(false));
        let watchdog = {
            let finished = Arc::clone(&finished);
            std::thread::spawn(move || {
                let deadline = std::time::Instant::now() + DEADLOCK_WATCHDOG;
                while std::time::Instant::now() < deadline {
                    if finished.load(Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                eprintln!(
                    "a_filtered_registry_round_trip_does_not_deadlock: the registry round trip did not \
                     finish in {DEADLOCK_WATCHDOG:?}: an access filter deadlocked the session by \
                     querying the client inside `can_view`"
                );
                std::process::abort();
            })
        };

        // The allowed side of the filter: a connection on the session socket binds a global the filter answers for.
        let mut application = Client::connect(session.socket());
        let plugin: wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::ZwlrLayerShellV1 = application
            .globals
            .bind(&application.qh, 1..=4, ())
            .expect("the session socket sees zwlr_layer_shell_v1");
        application.roundtrip();
        drop(plugin);

        // The denying side: every privileged global is refused to a sandbox, and refusing each one is a filter call
        // under the connection's own lock.
        let directory = tempfile::tempdir().expect("a temporary directory");
        let (sandbox_path, _context, _close) = create_sandbox(&mut application, &directory);
        let mut sandboxed = Client::connect(Path::new(&sandbox_path));
        sandboxed.roundtrip();
        assert!(
            sandboxed.has_global("wl_compositor"),
            "the connection is a working client"
        );
        for interface in PRIVILEGED {
            assert!(!sandboxed.has_global(interface), "a sandbox must not see {interface}");
        }

        finished.store(true, Ordering::SeqCst);
        watchdog.join().expect("the watchdog thread");
    });
}
