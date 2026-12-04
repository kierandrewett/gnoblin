//! The agent on a private session bus: a `Notify` client, and a plugin's side played by a second connection.
//!
//! Every test starts its own `dbus-daemon` (`gnoblin-service-testkit`), so none reaches the developer's session. What is asserted is
//! what a client and a plugin see on the bus: the name, the signals, and the answers.

use std::collections::HashMap;
use std::time::Duration;

use async_io::Timer;
use futures_lite::StreamExt as _;
use futures_lite::future::{block_on, or};
use gnoblin_service_notifications::{
    Entry, FREEDESKTOP_NAME, FREEDESKTOP_PATH, Mode, Notifications, PRIVATE_NAME, PRIVATE_PATH, start_on,
};
use gnoblin_service_testkit::Bus;
use zbus::connection::Builder;
use zbus::fdo::{DBusProxy, RequestNameFlags};
use zbus::{Connection, Proxy, Variant};

const PUBLIC: &str = "org.freedesktop.Notifications";
const PRIVATE: &str = "org.gnoblin.Notifications1";

/// How long a step waits for a signal before the test fails.
const PATIENCE: Duration = Duration::from_secs(10);

async fn connect(bus: &Bus) -> Connection {
    Builder::address(bus.address())
        .build()
        .await
        .expect("the private bus is up")
}

/// Fails the test, naming `what`, when `step` does not finish in time.
async fn soon<T>(what: &str, step: impl Future<Output = T>) -> T {
    or(async { Some(step.await) }, async {
        Timer::after(PATIENCE).await;
        None
    })
    .await
    .unwrap_or_else(|| panic!("{what} did not happen within {PATIENCE:?}"))
}

async fn public(connection: &Connection) -> Proxy<'static> {
    Proxy::new(connection, FREEDESKTOP_NAME, FREEDESKTOP_PATH, PUBLIC)
        .await
        .expect("a proxy")
}

async fn private(connection: &Connection) -> Proxy<'static> {
    Proxy::new(connection, PRIVATE_NAME, PRIVATE_PATH, PRIVATE)
        .await
        .expect("a proxy")
}

/// The agent on a bus of its own, and the bus.
fn agent(mode: Mode) -> (Bus, Notifications) {
    let bus = Bus::start();
    let connection = block_on(connect(&bus));
    let agent = start_on(connection, mode).expect("the agent starts");
    (bus, agent)
}

async fn has_owner(connection: &Connection, name: &str) -> bool {
    DBusProxy::new(connection)
        .await
        .expect("the bus proxy")
        .name_has_owner(name.try_into().expect("a name"))
        .await
        .expect("the bus answers")
}

async fn notify(client: &Connection, summary: &str, actions: &[&str], expire: i32) -> u32 {
    notify_with(client, 0, summary, actions, HashMap::new(), expire)
        .await
        .expect("Notify")
}

async fn notify_with(
    client: &Connection,
    replaces: u32,
    summary: &str,
    actions: &[&str],
    hints: HashMap<&str, Variant<'_>>,
    expire: i32,
) -> zbus::Result<u32> {
    public(client)
        .await
        .call(
            "Notify",
            &(
                "test app",
                replaces,
                "dialog-information",
                summary,
                "the body",
                actions.to_vec(),
                hints,
                expire,
            ),
        )
        .await
}

async fn serve(plugin: &Connection, capabilities: &[&str]) -> zbus::Result<()> {
    private(plugin).await.call("Serve", &(capabilities.to_vec(),)).await
}

async fn list(plugin: &Connection) -> Vec<Entry> {
    private(plugin).await.call("List", &()).await.expect("List")
}

async fn state(plugin: &Connection) -> (bool, String) {
    private(plugin).await.call("State", &()).await.expect("State")
}

/// The name of the D-Bus error a call failed with.
fn error_name(error: &zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(name, _, _) => name.to_string(),
        other => panic!("not a method error: {other}"),
    }
}

fn error_words(error: &zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(_, Some(words), _) => words.clone(),
        other => panic!("a method error with words: {other}"),
    }
}

#[test]
fn a_plugin_serves_gets_added_invokes_an_action_and_the_client_hears_it() {
    block_on(async {
        let (bus, _agent) = agent(Mode::Auto);
        let plugin = connect(&bus).await;
        let client = connect(&bus).await;
        assert!(
            !has_owner(&client, PUBLIC).await,
            "nothing owns the name before a plugin serves"
        );
        assert_eq!(state(&plugin).await, (false, String::new()));

        let mut added = private(&plugin)
            .await
            .receive_signal("Added")
            .await
            .expect("subscribed");
        serve(&plugin, &["actions", "body-markup"])
            .await
            .expect("serve claims the name");
        assert!(has_owner(&client, PUBLIC).await);
        assert_eq!(state(&plugin).await, (true, String::new()));
        let capabilities: Vec<String> = public(&client)
            .await
            .call("GetCapabilities", &())
            .await
            .expect("GetCapabilities");
        assert_eq!(capabilities, ["body", "actions", "body-markup"]);
        let information: (String, String, String, String) = public(&client)
            .await
            .call("GetServerInformation", &())
            .await
            .expect("GetServerInformation");
        assert_eq!((information.0.as_str(), information.3.as_str()), ("Gnoblin", "1.2"));

        let invoked = public(&client).await;
        let mut action = invoked.receive_signal("ActionInvoked").await.expect("subscribed");
        let mut token = invoked.receive_signal("ActivationToken").await.expect("subscribed");
        let mut closed = invoked.receive_signal("NotificationClosed").await.expect("subscribed");
        let id = notify(&client, "Hello", &["yes", "Yes", "no", "No"], -1).await;
        let told: Entry = soon("Added", added.next())
            .await
            .expect("a signal")
            .body()
            .deserialize()
            .expect("an entry");
        assert_eq!(
            (told.id, told.summary.as_str(), told.body.as_str()),
            (id, "Hello", "the body")
        );
        assert_eq!(told.app_name, "test app");
        assert_eq!(
            told.actions,
            [("yes".to_owned(), "Yes".to_owned()), ("no".to_owned(), "No".to_owned())]
        );
        assert_eq!(told.expire_ms, -1);

        private(&plugin)
            .await
            .call::<_, _, ()>("InvokeAction", &(id, "yes", "token-1"))
            .await
            .expect("InvokeAction");
        let tokened: (u32, String) = soon("ActivationToken", token.next())
            .await
            .expect("a signal")
            .body()
            .deserialize()
            .expect("args");
        assert_eq!(tokened, (id, "token-1".to_owned()));
        let invoked: (u32, String) = soon("ActionInvoked", action.next())
            .await
            .expect("a signal")
            .body()
            .deserialize()
            .expect("args");
        assert_eq!(invoked, (id, "yes".to_owned()));
        let closing: (u32, u32) = soon("NotificationClosed", closed.next())
            .await
            .expect("a signal")
            .body()
            .deserialize()
            .expect("args");
        assert_eq!(
            closing,
            (id, 2),
            "an action dismisses a notification that is not resident"
        );
        assert!(list(&plugin).await.is_empty());
    });
}

#[test]
fn with_serve_never_called_the_name_stays_free_and_a_client_cannot_notify() {
    block_on(async {
        let (bus, _agent) = agent(Mode::Auto);
        let plugin = connect(&bus).await;
        let client = connect(&bus).await;
        assert!(
            has_owner(&client, PRIVATE).await,
            "the private name is held from the start"
        );
        assert!(!has_owner(&client, PUBLIC).await);
        assert!(list(&plugin).await.is_empty());
        let refused = notify_with(&client, 0, "nobody listens", &[], HashMap::new(), -1)
            .await
            .expect_err("no server");
        assert!(
            matches!(&refused, zbus::Error::FDO(error) if matches!(**error, zbus::fdo::Error::ServiceUnknown(_))),
            "{refused}"
        );
        // The name is free for the user's own daemon.
        let rival = connect(&bus).await;
        rival
            .request_name_with_flags(PUBLIC, RequestNameFlags::DO_NOT_QUEUE)
            .await
            .expect("the name is free");
    });
}

#[test]
fn another_owner_makes_serve_fail_busy_and_names_it() {
    block_on(async {
        let (bus, _agent) = agent(Mode::Auto);
        let plugin = connect(&bus).await;
        let rival = connect(&bus).await;
        rival
            .request_name_with_flags(PUBLIC, RequestNameFlags::DO_NOT_QUEUE)
            .await
            .expect("the rival takes the name");
        let rival_name = rival.unique_name().expect("a unique name").to_string();

        let refused = serve(&plugin, &["actions"]).await.expect_err("the name is taken");
        assert_eq!(error_name(&refused), "org.gnoblin.Notifications1.Error.Busy");
        assert!(error_words(&refused).contains(&rival_name), "{}", error_words(&refused));
        let (serving, owner) = state(&plugin).await;
        assert!(!serving);
        assert!(owner.contains(&rival_name), "{owner}");
        // The rival still holds it: the agent never takes the name.
        let holder = DBusProxy::new(&plugin)
            .await
            .expect("proxy")
            .get_name_owner(PUBLIC.try_into().expect("name"))
            .await
            .expect("owner");
        assert_eq!(holder.to_string(), rival_name);
    });
}

#[test]
fn a_plugin_that_serves_after_the_other_daemon_left_gets_the_name() {
    block_on(async {
        let (bus, _agent) = agent(Mode::Auto);
        let plugin = connect(&bus).await;
        let rival = connect(&bus).await;
        rival
            .request_name_with_flags(PUBLIC, RequestNameFlags::DO_NOT_QUEUE)
            .await
            .expect("taken");
        serve(&plugin, &[]).await.expect_err("busy");
        let mut changes = private(&plugin)
            .await
            .receive_signal("StateChanged")
            .await
            .expect("subscribed");
        drop(rival);
        let told: (bool, String) = soon("StateChanged", changes.next())
            .await
            .expect("a signal")
            .body()
            .deserialize()
            .expect("args");
        assert_eq!(told, (false, String::new()), "the owner left");
        serve(&plugin, &[]).await.expect("the name is free now");
        assert_eq!(state(&plugin).await, (true, String::new()));
    });
}

#[test]
fn a_reload_keeps_the_name_and_the_next_plugin_lists_what_is_open() {
    block_on(async {
        let (bus, _agent) = agent(Mode::Auto);
        let client = connect(&bus).await;
        let first = connect(&bus).await;
        serve(&first, &["actions"]).await.expect("serve");
        let id = notify(&client, "Still here", &["a", "A"], 0).await;
        drop(first);
        assert!(
            has_owner(&client, PUBLIC).await,
            "the plugin going away does not give the name back"
        );

        let second = connect(&bus).await;
        let open = list(&second).await;
        assert_eq!(open.len(), 1);
        assert_eq!((open[0].id, open[0].summary.as_str()), (id, "Still here"));
        assert_eq!(state(&second).await, (true, String::new()));
        // Serving again changes nothing but the capabilities.
        serve(&second, &["actions", "persistence"]).await.expect("serve again");
        assert_eq!(list(&second).await.len(), 1);
    });
}

#[test]
fn a_notification_that_expires_with_no_plugin_attached_is_gone_and_the_client_hears_it() {
    block_on(async {
        let (bus, _agent) = agent(Mode::Auto);
        let client = connect(&bus).await;
        let first = connect(&bus).await;
        serve(&first, &[]).await.expect("serve");
        let mut closed = public(&client)
            .await
            .receive_signal("NotificationClosed")
            .await
            .expect("subscribed");
        let id = notify(&client, "Short lived", &[], 300).await;
        drop(first);
        let told: (u32, u32) = soon("NotificationClosed", closed.next())
            .await
            .expect("a signal")
            .body()
            .deserialize()
            .expect("args");
        assert_eq!(told, (id, 1), "expired");
        let second = connect(&bus).await;
        assert!(
            list(&second).await.is_empty(),
            "the next plugin does not list what expired"
        );
    });
}

#[test]
fn a_notification_that_arrives_with_no_plugin_attached_is_kept_for_the_next_one() {
    block_on(async {
        let (bus, _agent) = agent(Mode::Auto);
        let client = connect(&bus).await;
        let first = connect(&bus).await;
        serve(&first, &["actions"]).await.expect("serve");
        drop(first);
        let id = notify(&client, "While away", &[], 0).await;
        let second = connect(&bus).await;
        let open = list(&second).await;
        assert_eq!(
            (open.len(), open[0].id, open[0].summary.as_str()),
            (1, id, "While away")
        );
    });
}

#[test]
fn a_replacing_notify_keeps_the_id_and_the_plugin_is_told_replaced() {
    block_on(async {
        let (bus, _agent) = agent(Mode::Auto);
        let plugin = connect(&bus).await;
        let client = connect(&bus).await;
        serve(&plugin, &[]).await.expect("serve");
        let mut replaced = private(&plugin)
            .await
            .receive_signal("Replaced")
            .await
            .expect("subscribed");
        let id = notify(&client, "first", &[], 0).await;
        let again = notify_with(&client, id, "second", &[], HashMap::new(), 0)
            .await
            .expect("Notify");
        assert_eq!(again, id);
        let told: Entry = soon("Replaced", replaced.next())
            .await
            .expect("a signal")
            .body()
            .deserialize()
            .expect("an entry");
        assert_eq!((told.id, told.summary.as_str()), (id, "second"));
        assert_eq!(list(&plugin).await.len(), 1);
    });
}

#[test]
fn a_client_closing_its_notification_is_told_with_reason_three_to_both() {
    block_on(async {
        let (bus, _agent) = agent(Mode::Auto);
        let plugin = connect(&bus).await;
        let client = connect(&bus).await;
        serve(&plugin, &[]).await.expect("serve");
        let mut closed = private(&plugin)
            .await
            .receive_signal("Closed")
            .await
            .expect("subscribed");
        let mut told = public(&client)
            .await
            .receive_signal("NotificationClosed")
            .await
            .expect("subscribed");
        let id = notify(&client, "close me", &[], 0).await;
        public(&client)
            .await
            .call::<_, _, ()>("CloseNotification", &(id,))
            .await
            .expect("CloseNotification");
        let to_plugin: (u32, u32) = soon("Closed", closed.next())
            .await
            .expect("a signal")
            .body()
            .deserialize()
            .expect("args");
        let to_client: (u32, u32) = soon("NotificationClosed", told.next())
            .await
            .expect("a signal")
            .body()
            .deserialize()
            .expect("args");
        assert_eq!((to_plugin, to_client), ((id, 3), (id, 3)));
    });
}

#[test]
fn dismiss_and_reply_and_a_missing_action_answer_as_the_library_needs() {
    block_on(async {
        let (bus, _agent) = agent(Mode::Auto);
        let plugin = connect(&bus).await;
        let client = connect(&bus).await;
        serve(&plugin, &["actions", "inline-reply"]).await.expect("serve");
        let mut replied = public(&client)
            .await
            .receive_signal("NotificationReplied")
            .await
            .expect("subscribed");
        let mut closed = public(&client)
            .await
            .receive_signal("NotificationClosed")
            .await
            .expect("subscribed");
        let id = notify(&client, "ask", &["a", "A"], 0).await;

        let missing = private(&plugin)
            .await
            .call::<_, _, ()>("InvokeAction", &(id, "nope", ""))
            .await
            .expect_err("no such action");
        assert_eq!(error_name(&missing), "org.gnoblin.Notifications1.Error.NotFound");
        private(&plugin)
            .await
            .call::<_, _, ()>("Reply", &(id, "my answer"))
            .await
            .expect("Reply");
        let said: (u32, String) = soon("NotificationReplied", replied.next())
            .await
            .expect("a signal")
            .body()
            .deserialize()
            .expect("args");
        assert_eq!(said, (id, "my answer".to_owned()));

        let second = notify(&client, "dismiss me", &[], 0).await;
        private(&plugin)
            .await
            .call::<_, _, ()>("Dismiss", &(second,))
            .await
            .expect("Dismiss");
        let mut reasons = Vec::new();
        for _ in 0..2 {
            let closing: (u32, u32) = soon("NotificationClosed", closed.next())
                .await
                .expect("a signal")
                .body()
                .deserialize()
                .expect("args");
            reasons.push(closing);
        }
        assert_eq!(reasons, [(id, 2), (second, 2)]);
        let gone = private(&plugin)
            .await
            .call::<_, _, ()>("Dismiss", &(second,))
            .await
            .expect_err("already gone");
        assert_eq!(error_name(&gone), "org.gnoblin.Notifications1.Error.NotFound");
    });
}

#[test]
fn a_reply_is_refused_while_inline_reply_is_not_advertised() {
    block_on(async {
        let (bus, _agent) = agent(Mode::Auto);
        let plugin = connect(&bus).await;
        let client = connect(&bus).await;
        serve(&plugin, &[]).await.expect("serve");
        let id = notify(&client, "ask", &[], 0).await;
        let refused = private(&plugin)
            .await
            .call::<_, _, ()>("Reply", &(id, "hi"))
            .await
            .expect_err("unsupported");
        assert_eq!(error_name(&refused), "org.gnoblin.Notifications1.Error.Unsupported");
        let unknown = serve(&plugin, &["sound"]).await.expect_err("an unknown capability");
        assert_eq!(error_name(&unknown), "org.gnoblin.Notifications1.Error.InvalidArgs");
        assert!(error_words(&unknown).contains("`sound`"), "{}", error_words(&unknown));
    });
}

#[test]
fn an_image_hint_is_listed_and_handed_over_as_a_png() {
    block_on(async {
        let (bus, _agent) = agent(Mode::Auto);
        let plugin = connect(&bus).await;
        let client = connect(&bus).await;
        serve(&plugin, &["body-images"]).await.expect("serve");
        let pixels: Vec<u8> = vec![0x40; 2 * 2 * 4];
        let image = Variant::from(zbus::Structure::from((2_i32, 2_i32, 8_i32, true, 8_i32, 4_i32, pixels)));
        let mut hints = HashMap::new();
        hints.insert("image-data", image);
        hints.insert("urgency", Variant::U8(2));
        hints.insert("x-custom", Variant::from("anything"));
        let id = notify_with(&client, 0, "with a picture", &[], hints, -1)
            .await
            .expect("Notify");
        let open = list(&plugin).await;
        assert!(open[0].has_image);
        assert_eq!(open[0].urgency, 2);
        assert_eq!(open[0].hints, ["image-data", "urgency", "x-custom"]);
        assert_eq!(open[0].expire_ms, -1);
        let png: Vec<u8> = private(&plugin).await.call("Image", &(id,)).await.expect("Image");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let plain = notify(&client, "no picture", &[], 0).await;
        let none = private(&plugin)
            .await
            .call::<_, _, Vec<u8>>("Image", &(plain,))
            .await
            .expect_err("no image");
        assert_eq!(error_name(&none), "org.gnoblin.Notifications1.Error.NotFound");
    });
}

#[test]
fn stop_closes_what_is_open_as_undefined_and_frees_the_name() {
    block_on(async {
        let (bus, _agent) = agent(Mode::Auto);
        let plugin = connect(&bus).await;
        let client = connect(&bus).await;
        serve(&plugin, &[]).await.expect("serve");
        let mut closed = public(&client)
            .await
            .receive_signal("NotificationClosed")
            .await
            .expect("subscribed");
        let id = notify(&client, "going", &[], 0).await;
        private(&plugin)
            .await
            .call::<_, _, ()>("Stop", &())
            .await
            .expect("Stop");
        let told: (u32, u32) = soon("NotificationClosed", closed.next())
            .await
            .expect("a signal")
            .body()
            .deserialize()
            .expect("args");
        assert_eq!(told, (id, 4));
        assert!(!has_owner(&client, PUBLIC).await);
        assert_eq!(state(&plugin).await, (false, String::new()));
        assert!(list(&plugin).await.is_empty());
        // Serving again claims it again.
        serve(&plugin, &[]).await.expect("serve again");
        assert!(has_owner(&client, PUBLIC).await);
    });
}

#[test]
fn mode_on_claims_the_name_at_once_and_keeps_what_arrives_for_the_first_plugin() {
    block_on(async {
        let (bus, agent) = agent(Mode::Auto);
        let client = connect(&bus).await;
        assert!(!has_owner(&client, PUBLIC).await);
        agent.set_mode(Mode::On);
        assert!(
            has_owner(&client, PUBLIC).await,
            "`on` claims the name without a plugin"
        );
        let id = notify(&client, "early", &["a", "A"], 0).await;
        let plugin = connect(&bus).await;
        assert_eq!(state(&plugin).await, (true, String::new()));
        let open = list(&plugin).await;
        assert_eq!((open.len(), open[0].id), (1, id));
        assert_eq!(
            open[0].actions.len(),
            1,
            "the default capabilities of `on` keep actions"
        );
        serve(&plugin, &["actions", "body-markup"])
            .await
            .expect("a plugin may still say what it can show");
        let capabilities: Vec<String> = public(&client)
            .await
            .call("GetCapabilities", &())
            .await
            .expect("GetCapabilities");
        assert_eq!(capabilities, ["body", "actions", "body-markup"]);
    });
}

#[test]
fn mode_on_leaves_a_name_another_program_holds_to_it() {
    block_on(async {
        let (bus, agent) = agent(Mode::Auto);
        let rival = connect(&bus).await;
        rival
            .request_name_with_flags(PUBLIC, RequestNameFlags::DO_NOT_QUEUE)
            .await
            .expect("taken");
        agent.set_mode(Mode::On);
        let plugin = connect(&bus).await;
        let (serving, owner) = state(&plugin).await;
        assert!(!serving);
        assert!(owner.contains(rival.unique_name().expect("a name").as_str()), "{owner}");
    });
}

#[test]
fn mode_off_refuses_serve_and_gives_back_a_name_it_held() {
    block_on(async {
        let (bus, agent) = agent(Mode::Auto);
        let plugin = connect(&bus).await;
        serve(&plugin, &[]).await.expect("serve");
        assert!(has_owner(&plugin, PUBLIC).await);
        agent.set_mode(Mode::Off);
        assert!(!has_owner(&plugin, PUBLIC).await, "`off` gives the name back");
        let refused = serve(&plugin, &[]).await.expect_err("disabled");
        assert_eq!(error_name(&refused), "org.gnoblin.Notifications1.Error.Disabled");
        assert!(
            error_words(&refused).contains("notifications.server"),
            "{}",
            error_words(&refused)
        );
    });
}

#[test]
fn a_second_agent_on_the_same_bus_does_not_start() {
    let bus = Bus::start();
    let first = block_on(connect(&bus));
    let _agent = start_on(first, Mode::Auto).expect("the first starts");
    let second = block_on(connect(&bus));
    assert!(start_on(second, Mode::Auto).is_none(), "the private name is taken");
}
