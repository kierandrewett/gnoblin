//! Example 43 run for real from the three languages: the shipped binary as a guardian session, so the services role runs and serves its
//! notification agent on a private session bus (`DBUS_SESSION_BUS_ADDRESS`), a shell that serves notifications, and a `Notify` client on the
//! same bus.
//!
//! What is asserted is what each shell logs and what the client receives:
//!
//! 1. the shell serves: it logs that `serve` succeeded, and the client finds `org.freedesktop.Notifications` owned and the capabilities
//!    the shell asked for;
//! 2. the client sends a notification with two actions: the shell is told it was added; `Super+Return` chooses its first action, the
//!    client receives `ActionInvoked` and then `NotificationClosed` (dismissed), and the shell is told it closed;
//! 3. the client replaces a notification (the shell is told, with the property that changed) and closes it (reason 3);
//! 4. `Super+r` replies to a notification: the client receives `NotificationReplied`;
//! 5. a notification that asked for 300 ms expires, and the shell is told;
//! 6. the script shells are reloaded with a notification open: the name stays owned, the new generation lists the notification at once,
//!    and `Super+d` dismisses it from the new generation.
//!
//! A second test per language holds the name with another program first: `serve` fails `busy` and names it, `owner` reads it, and once
//! it left, `Super+s` serves.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use futures_lite::StreamExt as _;
use futures_lite::future::{block_on, poll_once};
use gnoblin_service_testkit::Bus;
use zbus::connection::Builder;
use zbus::fdo::{DBusProxy, RequestNameFlags};
use zbus::proxy::SignalStream;
use zbus::{Connection, Proxy};

use crate::support::native_shell::{
    Gnoblin, Home, KEY_D, KEY_ENTER, KEY_R, KEY_S, Launch, Start, Typist, services_shells, staged_library_path,
    start_script,
};
use crate::{copy_example, first_after, save_again};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

/// How long a step waits for the client's side before the test fails.
const PATIENCE: Duration = Duration::from_secs(20);

/// The next message of `stream`; the test fails, naming `what`, when none comes.
#[track_caller]
fn message(what: &str, stream: &mut SignalStream<'static>) -> zbus::Message {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(Some(message)) = block_on(poll_once(stream.next())) {
            return message;
        }
        assert!(Instant::now() < deadline, "{what} did not arrive within {PATIENCE:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A program that sends notifications and listens for what the user did with them.
struct Client {
    connection: Connection,
    actions: SignalStream<'static>,
    closed: SignalStream<'static>,
    replied: SignalStream<'static>,
}

impl Client {
    fn connect(bus: &Bus) -> Client {
        block_on(async {
            let connection = Builder::address(bus.address())
                .build()
                .await
                .expect("the private bus is up");
            let proxy = Client::proxy(&connection).await;
            Client {
                actions: proxy.receive_signal("ActionInvoked").await.expect("subscribed"),
                closed: proxy.receive_signal("NotificationClosed").await.expect("subscribed"),
                replied: proxy.receive_signal("NotificationReplied").await.expect("subscribed"),
                connection,
            }
        })
    }

    async fn proxy(connection: &Connection) -> Proxy<'static> {
        Proxy::new(connection, NAME, PATH, NAME).await.expect("a proxy")
    }

    fn owned(&self) -> bool {
        block_on(async {
            DBusProxy::new(&self.connection)
                .await
                .expect("the bus proxy")
                .name_has_owner(NAME.try_into().expect("a name"))
                .await
                .expect("the bus answers")
        })
    }

    fn owner(&self) -> String {
        block_on(async {
            DBusProxy::new(&self.connection)
                .await
                .expect("the bus proxy")
                .get_name_owner(NAME.try_into().expect("a name"))
                .await
                .expect("an owner")
                .to_string()
        })
    }

    fn capabilities(&self) -> Vec<String> {
        block_on(async {
            Client::proxy(&self.connection)
                .await
                .call("GetCapabilities", &())
                .await
                .expect("GetCapabilities")
        })
    }

    /// Sends a notification that replaces `replaces` (0 for a new one), and gives its id.
    fn notify(&self, replaces: u32, summary: &str, actions: &[&str], expire: i32) -> u32 {
        block_on(async {
            Client::proxy(&self.connection)
                .await
                .call(
                    "Notify",
                    &(
                        "Client",
                        replaces,
                        "dialog-information",
                        summary,
                        "body",
                        actions.to_vec(),
                        HashMap::<&str, zbus::Variant<'_>>::new(),
                        expire,
                    ),
                )
                .await
                .expect("Notify")
        })
    }

    fn close(&self, id: u32) {
        block_on(async {
            Client::proxy(&self.connection)
                .await
                .call::<_, _, ()>("CloseNotification", &(id,))
                .await
                .expect("CloseNotification");
        });
    }

    #[track_caller]
    fn expect_closed(&mut self, id: u32, reason: u32) {
        let closed: (u32, u32) = message("NotificationClosed", &mut self.closed)
            .body()
            .deserialize()
            .expect("the arguments of NotificationClosed");
        assert_eq!(closed, (id, reason), "NotificationClosed");
    }

    #[track_caller]
    fn expect_invoked(&mut self, id: u32, key: &str) {
        let invoked: (u32, String) = message("ActionInvoked", &mut self.actions)
            .body()
            .deserialize()
            .expect("the arguments of ActionInvoked");
        assert_eq!(invoked, (id, key.to_owned()), "ActionInvoked");
    }

    #[track_caller]
    fn expect_replied(&mut self, id: u32, text: &str) {
        let replied: (u32, String) = message("NotificationReplied", &mut self.replied)
            .body()
            .deserialize()
            .expect("the arguments of NotificationReplied");
        assert_eq!(replied, (id, text.to_owned()), "NotificationReplied");
    }
}

/// A session of example 43's `file` (its Rust shell when there is none) on `bus`: the guardian, with its services role.
fn start(bus: &Bus, file: Option<&str>) -> (Option<tempfile::TempDir>, Gnoblin) {
    match file {
        Some(file) => {
            let dir = copy_example("43-services-notifications");
            let session = start_script(
                Start::Guardian,
                &dir.path().join(file),
                &[("DBUS_SESSION_BUS_ADDRESS", bus.address())],
            );
            (Some(dir), session)
        }
        None => {
            let launch = Launch::guardian(&[])
                .with_arg(services_shells().notifications.clone())
                .with_env("LD_LIBRARY_PATH", &staged_library_path())
                .with_env("DBUS_SESSION_BUS_ADDRESS", bus.address());
            (None, Gnoblin::launch(Home::new(), launch))
        }
    }
}

/// Steps 1 to 6 of the module's list, with `reload` (step 6) for the script shells.
#[track_caller]
fn assert_the_shell_serves_and_acts(session: &mut Gnoblin, bus: &Bus, reload: Option<&dyn Fn()>) {
    // 1. The shell serves.
    session.wait_log("the shell read the notification service", |line| {
        line.contains("notifications read:")
    });
    session.wait_log("serve succeeded", |line| line.contains("notifications serve: ok"));
    session.wait_log("the shell reads that it serves", |line| {
        line.contains("notifications changed:") && line.contains("available=true") && line.contains("serving=true")
    });
    let mut client = Client::connect(bus);
    assert!(client.owned(), "Gnoblin owns {NAME} once a shell served");
    assert_eq!(client.capabilities(), ["body", "actions", "inline-reply"]);

    // 2. A notification with two actions arrives, and the shell chooses the first.
    let mut typist = Typist::connect(&session.wayland());
    let hello = client.notify(0, "Hello", &["yes", "Yes", "no", "No"], 0);
    session.wait_log("the shell was told it arrived", |line| {
        line.contains("notifications added: Client:Hello:yes+no")
    });
    typist.super_plus(KEY_ENTER);
    session.wait_log("Super+Return chose the first action", |line| {
        line.contains("notifications invoke Hello yes: ok")
    });
    client.expect_invoked(hello, "yes");
    client.expect_closed(hello, 2);
    session.wait_log("the shell was told it closed", |line| {
        line.contains("notifications closed: Hello dismissed")
    });

    // 3. The application sends it again under its id, then closes it.
    let draft = client.notify(0, "Draft", &[], 0);
    session.wait_log("the shell was told the draft arrived", |line| {
        line.contains("notifications added: Client:Draft:")
    });
    assert_eq!(
        client.notify(draft, "Draft 2", &[], 0),
        draft,
        "a replacement keeps its id"
    );
    session.wait_log("the shell was told it was replaced", |line| {
        line.contains("notifications replaced: Client:Draft 2:")
    });
    session.wait_log("the shell was told which property changed", |line| {
        line.contains("notifications summary: Draft 2")
    });
    client.close(draft);
    client.expect_closed(draft, 3);
    session.wait_log("the shell was told the application closed it", |line| {
        line.contains("notifications closed: Draft 2 closed")
    });

    // 4. The user answers one.
    let question = client.notify(0, "Question", &[], 0);
    session.wait_log("the shell was told the question arrived", |line| {
        line.contains("notifications added: Client:Question:")
    });
    typist.super_plus(KEY_R);
    session.wait_log("Super+r replied", |line| {
        line.contains("notifications reply Question: ok")
    });
    client.expect_replied(question, "ok");
    client.expect_closed(question, 2);

    // 5. One that asks for 300 ms goes by itself.
    let brief = client.notify(0, "Brief", &[], 300);
    client.expect_closed(brief, 1);
    session.wait_log("the shell was told it expired", |line| {
        line.contains("notifications closed: Brief expired")
    });

    // 6. A reload with a notification open: the name stays, and the new generation lists it.
    let kept = client.notify(0, "Kept", &["a", "A"], 0);
    session.wait_log("the shell was told it arrived", |line| {
        line.contains("notifications added: Client:Kept:a")
    });
    if let Some(reload) = reload {
        let read = first_after(session, "notifications read:", reload);
        assert!(
            client.owned(),
            "a reload does not give the name back: {}",
            session.log_text()
        );
        assert!(
            read.contains("available=true") && read.contains("serving=true") && read.contains("open=Client:Kept:a"),
            "a reload keeps the library's client and the agent's notifications, so the new generation reads them at once: {read}"
        );
        let mut typist = Typist::connect(&session.wayland());
        typist.super_plus(KEY_D);
        session.wait_log("the new generation dismissed it", |line| {
            line.contains("notifications dismiss Kept: ok")
        });
        client.expect_closed(kept, 2);
    }
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn example_43_a_rust_shell_serves_notifications_and_acts_on_them() {
    let bus = Bus::start();
    let (_, mut session) = start(&bus, None);
    assert_the_shell_serves_and_acts(&mut session, &bus, None);
}

/// A script shell of example 43 and a reload of it.
fn script(file: &str) {
    let bus = Bus::start();
    let (dir, mut session) = start(&bus, Some(file));
    let dir = dir.expect("a copy of the example");
    let path = dir.path().join(file);
    assert_the_shell_serves_and_acts(&mut session, &bus, Some(&|| save_again(&path)));
    assert!(!session.log_text().contains("Traceback"), "{}", session.log_text());
}

#[test]
fn example_43_a_typescript_shell_serves_notifications_and_keeps_them_across_a_reload() {
    script("shell.ts");
}

#[test]
fn example_43_a_python_shell_serves_notifications_and_keeps_them_across_a_reload() {
    script("shell.py");
}

/// The shell's `serve` fails `busy` while another program holds the name, `owner` names it, and `Super+s` serves once it left.
#[track_caller]
fn assert_serve_is_refused_while_another_daemon_holds_the_name(session: &mut Gnoblin, rival: Connection, bus: &Bus) {
    let rival_name = rival.unique_name().expect("a unique name").to_string();
    let client = Client::connect(bus);
    session.wait_log("serve was refused as busy, naming the holder", |line| {
        line.contains("notifications serve: busy") && line.contains(&rival_name)
    });
    session.wait_log("the shell reads who holds the name", |line| {
        line.contains("notifications changed:")
            && line.contains("serving=false")
            && line.contains(&rival_name)
            && !line.contains("owner= ")
    });
    assert_eq!(
        client.owner(),
        rival_name,
        "Gnoblin never takes the name from another daemon"
    );

    drop(rival);
    session.wait_log("the shell was told the other program left", |line| {
        line.contains("notifications changed:") && line.contains("serving=false owner= ")
    });
    let mut typist = Typist::connect(&session.wayland());
    typist.super_plus(KEY_S);
    session.wait_log("serve succeeded once the other program left", |line| {
        line.contains("notifications serve: ok")
    });
    session.wait_log(
        "the shell reads that it serves and nobody else holds the name",
        |line| line.contains("notifications changed:") && line.contains("serving=true owner= "),
    );
    assert_ne!(client.owner(), rival_name);
}

fn busy(file: Option<&str>) {
    let bus = Bus::start();
    let rival = block_on(async {
        let connection = Builder::address(bus.address())
            .build()
            .await
            .expect("the private bus is up");
        connection
            .request_name_with_flags(NAME, RequestNameFlags::DO_NOT_QUEUE)
            .await
            .expect("the rival takes the name");
        connection
    });
    let (_dir, mut session) = start(&bus, file);
    assert_serve_is_refused_while_another_daemon_holds_the_name(&mut session, rival, &bus);
}

#[test]
fn example_43_a_rust_shell_is_refused_while_another_daemon_holds_the_name() {
    busy(None);
}

#[test]
fn example_43_a_typescript_shell_is_refused_while_another_daemon_holds_the_name() {
    busy(Some("shell.ts"));
}

#[test]
fn example_43_a_python_shell_is_refused_while_another_daemon_holds_the_name() {
    busy(Some("shell.py"));
}
