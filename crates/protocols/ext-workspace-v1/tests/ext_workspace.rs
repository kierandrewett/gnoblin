//! `ext_workspace_manager_v1`: the workspace list a panel reads, from a real client.
//!
//! The scenarios are the failure modes listed at the top of `crates/protocols/ext-workspace-v1/src/lib.rs`. The compositor keeps
//! no workspaces: the list is the seat's declared workspaces and the one the plugin wrote to `active_workspace`, so
//! the tests that need a plugin use the stand-in of `tests/session/plugin.rs` to write it, and the ones that declare
//! workspaces start the session with a configuration that does. Who may bind the manager is `tests/access.rs`: the
//! manager is in its `PRIVILEGED` list.

use gnoblin_wayland_testkit::session;

use session::plugin::Plugin;
use session::{Client, Session};
use wayland_client::Proxy;
use wayland_protocols::ext::workspace::v1::client::{
    ext_workspace_group_handle_v1::ExtWorkspaceGroupHandleV1, ext_workspace_handle_v1::ExtWorkspaceHandleV1,
    ext_workspace_manager_v1::ExtWorkspaceManagerV1,
};

/// The `active` bit of a workspace's state.
const ACTIVE: u32 = 1;

/// Binds the manager on a privileged connection and waits for the batch the bind is answered with.
#[track_caller]
fn bind(client: &mut Client) -> ExtWorkspaceManagerV1 {
    let before = client.state.workspace_view.dones;
    let manager: ExtWorkspaceManagerV1 = client
        .globals
        .bind(&client.qh, 1..=1, ())
        .expect("a privileged client sees the workspace manager");
    client.wait_until("the first done", |app| app.workspace_view.dones > before);
    manager
}

/// The group object, found from the workspace the group entered.
fn web_group(client: &Client) -> ExtWorkspaceGroupHandleV1 {
    let object = client.state.workspace_view.group.clone().expect("the group was sent");
    ExtWorkspaceGroupHandleV1::from_id(&client.connection, object).expect("the group is alive")
}

fn present(client: &Client) -> Vec<(String, String, u32)> {
    client.state.workspace_view.present()
}

#[test]
fn an_application_does_not_see_the_workspace_manager() {
    Session::start().run(|session| {
        let application = Client::connect(session.socket());
        assert!(!application.has_global("ext_workspace_manager_v1"));
        let privileged = Client::connect(session.privileged_socket());
        assert!(privileged.has_global("ext_workspace_manager_v1"));
    });
}

#[test]
fn a_client_is_told_the_session_workspaces_when_it_binds() {
    Session::start().run(|session| {
        let mut client = Client::connect(session.privileged_socket());
        let _manager = bind(&mut client);
        let view = &client.state.workspace_view;
        assert_eq!(
            present(&client),
            [("1".to_owned(), "1".to_owned(), ACTIVE)],
            "a session that declares none has one workspace, and it is the one shown"
        );
        assert_eq!(view.workspaces[0].1.capabilities, Some(0), "and no request is on offer");
        assert_eq!(view.group_capabilities, Some(0));
        assert_eq!(view.in_group.len(), 1, "the group holds the workspace");
        assert_eq!(view.outputs_entered, 1, "and the one output this client bound");
        assert_eq!(view.dones, 1, "everything arrived in one batch");
    });
}

#[test]
fn declared_workspaces_are_listed_with_their_names() {
    let (plugin, hooks) = Plugin::new();
    Session::start_declaring(&["code:Code", "web:Web", "plain"], hooks).run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.privileged_socket());
        let _manager = bind(&mut client);
        assert_eq!(
            present(&client),
            [
                ("code".to_owned(), "Code".to_owned(), 0),
                ("web".to_owned(), "Web".to_owned(), 0),
                ("plain".to_owned(), "plain".to_owned(), 0),
            ],
            "the order is the declared one, and with several workspaces and none named active, none is"
        );
        assert_eq!(client.state.workspace_view.in_group.len(), 3);
    });
}

#[test]
fn the_plugins_active_workspace_is_the_active_one() {
    let (plugin, hooks) = Plugin::new();
    Session::start_declaring(&["code:Code", "web:Web"], hooks).run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.privileged_socket());
        let _manager = bind(&mut client);

        plugin.declare_active_workspace("web");
        client.wait_until("web to be active", |app| {
            app.workspace_view
                .present()
                .iter()
                .any(|(id, _, state)| id == "web" && *state == ACTIVE)
        });
        assert_eq!(
            present(&client),
            [
                ("code".to_owned(), "Code".to_owned(), 0),
                ("web".to_owned(), "Web".to_owned(), ACTIVE),
            ]
        );

        // The change is one batch: the client heard a `done` for it.
        let dones = client.state.workspace_view.dones;
        plugin.declare_active_workspace("code");
        client.wait_until("code to be active", |app| {
            app.workspace_view
                .present()
                .iter()
                .any(|(id, _, state)| id == "code" && *state == ACTIVE)
        });
        assert!(client.state.workspace_view.dones > dones, "the change ends in a done");
        assert_eq!(
            client
                .state
                .workspace_view
                .present()
                .iter()
                .filter(|(_, _, state)| *state == ACTIVE)
                .count(),
            1,
            "exactly one workspace is active"
        );
    });
}

#[test]
fn no_plugin_and_several_workspaces_means_none_active() {
    // Declared workspaces and nobody to say which one is shown: the compositor does not know, so it says none.
    let (_plugin, hooks) = Plugin::new();
    Session::start_declaring(&["a:A", "b:B"], hooks).run(|session| {
        let mut client = Client::connect(session.privileged_socket());
        let _manager = bind(&mut client);
        assert!(
            present(&client).iter().all(|(_, _, state)| *state == 0),
            "{:?}",
            present(&client)
        );
    });
}

#[test]
fn a_late_client_is_told_the_same_state() {
    let (plugin, hooks) = Plugin::new();
    Session::start_declaring(&["code:Code", "web:Web"], hooks).run(move |session| {
        plugin.attach();
        plugin.declare_active_workspace("web");
        let mut early = Client::connect(session.privileged_socket());
        let _early = bind(&mut early);
        early.wait_until("web to be active", |app| {
            app.workspace_view
                .present()
                .iter()
                .any(|(id, _, state)| id == "web" && *state == ACTIVE)
        });

        let mut late = Client::connect(session.privileged_socket());
        let _late = bind(&mut late);
        assert_eq!(present(&late), present(&early));
    });
}

#[test]
fn requests_without_capabilities_are_ignored() {
    let (plugin, hooks) = Plugin::new();
    Session::start_declaring(&["code:Code", "web:Web"], hooks).run(move |session| {
        plugin.attach();
        plugin.declare_active_workspace("code");
        let mut client = Client::connect(session.privileged_socket());
        let manager = bind(&mut client);
        client.wait_until("code to be active", |app| {
            app.workspace_view
                .present()
                .iter()
                .any(|(id, _, state)| id == "code" && *state == ACTIVE)
        });
        let before = present(&client);

        // Asking for what was never offered does nothing, and the connection survives it.
        let object = client
            .state
            .workspace_view
            .workspaces
            .iter()
            .find(|(_, seen)| seen.id == "web")
            .and_then(|(_, seen)| seen.object.clone())
            .expect("the web workspace");
        let web = ExtWorkspaceHandleV1::from_id(&client.connection, object).expect("the handle is alive");
        web.activate();
        web.deactivate();
        web.assign(&web_group(&client));
        web.remove();
        web_group(&client).create_workspace("scratch".to_owned());
        manager.commit();
        client.roundtrip();
        assert_eq!(
            present(&client),
            before,
            "none of the requests changed anything, and the connection survived them"
        );
    });
}

#[test]
fn a_stopped_manager_is_finished_and_forgotten() {
    let (plugin, hooks) = Plugin::new();
    Session::start_declaring(&["code:Code", "web:Web"], hooks).run(move |session| {
        plugin.attach();
        let mut client = Client::connect(session.privileged_socket());
        let manager = bind(&mut client);
        manager.stop();
        client.wait_until("finished", |app| app.workspace_view.finished);

        // Nothing is sent to it after that: a change on the seat leaves the connection as it is.
        let dones = client.state.workspace_view.dones;
        plugin.declare_active_workspace("web");
        let mut other = Client::connect(session.privileged_socket());
        let _other = bind(&mut other);
        other.wait_until("web to be active", |app| {
            app.workspace_view
                .present()
                .iter()
                .any(|(id, _, state)| id == "web" && *state == ACTIVE)
        });
        client.roundtrip();
        assert_eq!(client.state.workspace_view.dones, dones);
    });
}
