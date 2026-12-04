//! The built backend, started on a private bus with no compositor IPC.
//!
//! This is the process a bus activation starts: the binary, the session bus it is given, and
//! no inherited descriptor and no reachable socket. The test checks what a caller can rely
//! on: the name is claimed, `Settings` answers, a capture is refused with a reason rather
//! than a crash, the process ends when the bus does, and the permission store never keeps a
//! screenshot answer for a caller with no app id.

mod support;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use support::bounded;
use support::bus::Bus;
use zbus::connection::Builder;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, ObjectPath, OwnedVariant, Proxy, Variant, fdo};

const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.gnoblin";
const PATH: &str = "/org/freedesktop/portal/desktop";
const DEADLINE: Duration = Duration::from_secs(15);
/// How long one whole test may take: the backend's start, its name, and every call after it. A
/// call that is lost fails the test here, naming it, instead of holding the job.
const LIMIT: Duration = Duration::from_secs(60);

/// The backend, spawned against one bus, killed on drop.
struct Backend {
    child: Child,
}

impl Backend {
    /// Start the binary with the session bus given and no compositor IPC reachable, as the bus activates it: with no
    /// argument, so it may not take the bus for its own.
    fn start(bus: &Bus, directory: &Path) -> Backend {
        Backend::start_with(bus, directory, &[])
    }

    /// Start the binary as [`Backend::start`] does, with `arguments`.
    fn start_with(bus: &Bus, directory: &Path, arguments: &[&str]) -> Backend {
        let child = Command::new(env!("CARGO_BIN_EXE_xdg-desktop-portal-gnoblin"))
            .args(arguments)
            .env("DBUS_SESSION_BUS_ADDRESS", bus.address())
            .env_remove("GNOBLIN_IPC_FD")
            // A path that does not exist: the connect fails, and the backend degrades.
            .env("GNOBLIN_IPC_SOCKET", directory.join("no-compositor.sock"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("the backend binary starts");
        Backend { child }
    }

    /// The exit status, if the process has exited.
    fn exited(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().expect("the child can be polled")
    }

    /// Block until the process exits, or panic at the deadline.
    fn wait_for_exit(&mut self) -> ExitStatus {
        let start = Instant::now();
        loop {
            if let Some(status) = self.exited() {
                return status;
            }
            assert!(start.elapsed() < DEADLINE, "the backend outlived its bus");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A fresh directory under the target's temporary space, for the socket path.
fn scratch(name: &str) -> PathBuf {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    std::fs::create_dir_all(&directory).expect("the scratch directory is created");
    directory
}

/// A caller connection on the private bus.
async fn caller(bus: &Bus) -> Connection {
    Builder::address(bus.address())
        .build()
        .await
        .expect("a caller connects to the private bus")
}

/// Wait until something owns the backend's name, or panic at the deadline.
async fn wait_for_name(connection: &Connection, backend: &mut Backend) {
    let dbus = fdo::DBusProxy::new(connection).await.expect("the bus proxy");
    let start = Instant::now();
    loop {
        if dbus
            .name_has_owner(BUS_NAME.try_into().expect("the name is valid"))
            .await
            .expect("the name query answers")
        {
            return;
        }
        if let Some(status) = backend.exited() {
            panic!("the backend exited before claiming its name: {status}");
        }
        assert!(start.elapsed() < DEADLINE, "the backend never claimed {BUS_NAME}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn starts_without_compositor_ipc_and_serves_settings() {
    bounded::within("reading every setting from the started backend", LIMIT, || {
        let bus = Bus::start();
        let directory = scratch("activation-settings");
        let mut backend = Backend::start(&bus, &directory);
        zbus::block_on(async {
            let connection = caller(&bus).await;
            wait_for_name(&connection, &mut backend).await;

            let settings = Proxy::new(&connection, BUS_NAME, PATH, "org.freedesktop.impl.portal.Settings")
                .await
                .expect("the settings proxy");
            // An empty filter asks for every namespace. The call answers with no compositor
            // behind it: the table is empty, and an empty table is a valid answer.
            let namespaces: Vec<String> = Vec::new();
            let _all: BTreeMap<String, BTreeMap<String, OwnedVariant>> = settings
                .call("ReadAll", &(namespaces,))
                .await
                .expect("ReadAll answers with no compositor behind it");
        });

        assert!(
            backend.exited().is_none(),
            "the backend is still serving after a settings read"
        );
    });
}

#[test]
fn refuses_capture_without_a_plugin_and_keeps_serving() {
    bounded::within("asking the started backend for a screenshot", LIMIT, || {
        let bus = Bus::start();
        let directory = scratch("activation-refuse");
        let mut backend = Backend::start(&bus, &directory);
        let text = zbus::block_on(async {
            let connection = caller(&bus).await;
            wait_for_name(&connection, &mut backend).await;

            let screenshot = Proxy::new(&connection, BUS_NAME, PATH, "org.freedesktop.impl.portal.Screenshot")
                .await
                .expect("the screenshot proxy");
            let handle = ObjectPath::try_from("/org/freedesktop/portal/desktop/request/activation/shot")
                .expect("the handle is a valid object path");
            let options: HashMap<&str, Variant<'_>> = HashMap::new();
            let refusal = screenshot
                .call_method("Screenshot", &(handle, "", "", options))
                .await
                .expect_err("a capture with no plugin is refused");
            refusal.to_string()
        });

        assert!(
            text.contains("portal.ui"),
            "the refusal names the missing slot, got: {text}"
        );
        assert!(
            backend.exited().is_none(),
            "the backend is still serving after a refused capture"
        );
    });
}

#[test]
fn exits_when_the_bus_goes_away() {
    bounded::within("waiting for the started backend to end with its bus", LIMIT, || {
        let bus = Bus::start();
        let directory = scratch("activation-exit");
        let mut backend = Backend::start(&bus, &directory);
        zbus::block_on(async {
            let connection = caller(&bus).await;
            wait_for_name(&connection, &mut backend).await;
        });

        drop(bus);
        let status = backend.wait_for_exit();
        assert!(status.success(), "a bus loss is a clean exit, got {status}");
    });
}

/// `org.freedesktop.impl.portal.*` names a member and a property the frontend looks up by
/// spelling: `ConnectToEIS`, and a lowercase `version`. A backend that spells either another way
/// is a backend the frontend cannot call or read, with no error to say why.
#[test]
fn spells_the_members_and_properties_the_frontend_looks_up() {
    const VERSIONED: [&str; 8] = [
        "org.freedesktop.impl.portal.Screenshot",
        "org.freedesktop.impl.portal.ScreenCast",
        "org.freedesktop.impl.portal.RemoteDesktop",
        "org.freedesktop.impl.portal.InputCapture",
        "org.freedesktop.impl.portal.GlobalShortcuts",
        "org.freedesktop.impl.portal.Clipboard",
        "org.freedesktop.impl.portal.Settings",
        "org.freedesktop.impl.portal.Inhibit",
    ];
    bounded::within("reading the spelling of the started backend's members", LIMIT, || {
        let bus = Bus::start();
        let directory = scratch("activation-spelling");
        let mut backend = Backend::start(&bus, &directory);
        zbus::block_on(async {
            let connection = caller(&bus).await;
            wait_for_name(&connection, &mut backend).await;

            let properties = Proxy::new(&connection, BUS_NAME, PATH, "org.freedesktop.DBus.Properties")
                .await
                .expect("the properties proxy");
            for interface in VERSIONED {
                let version: OwnedVariant = properties
                    .call("Get", &(interface, "version"))
                    .await
                    .unwrap_or_else(|error| panic!("{interface} serves `version`: {error}"));
                let version = u32::try_from(&version).expect("`version` is a u32");
                assert!(version >= 1, "{interface} reports a version");
            }

            let introspectable = Proxy::new(&connection, BUS_NAME, PATH, "org.freedesktop.DBus.Introspectable")
                .await
                .expect("the introspection proxy");
            let description: String = introspectable
                .call("Introspect", &())
                .await
                .expect("Introspect answers");
            for interface in [
                "org.freedesktop.impl.portal.RemoteDesktop",
                "org.freedesktop.impl.portal.InputCapture",
            ] {
                let start = description
                    .find(&format!("<interface name=\"{interface}\">"))
                    .unwrap_or_else(|| panic!("{interface} is exported"));
                let end = description[start..]
                    .find("</interface>")
                    .map_or(description.len(), |offset| start + offset);
                assert!(
                    description[start..end].contains("<method name=\"ConnectToEIS\">"),
                    "{interface} serves ConnectToEIS, spelled as the spec does"
                );
            }
        });
    });
}

const STORE_NAME: &str = "org.freedesktop.impl.portal.PermissionStore";
const STORE_PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";

/// The argument the guardian starts the backend with when the session bus is the session's own.
const BUS_OWNED: &str = "--session-bus-owned";

/// One table's rows: resource id, then app id, then the permissions stored for it.
type Rows = HashMap<(String, String), HashMap<String, Vec<String>>>;

/// xdg-permission-store as the portal frontend and this backend use it: `Lookup`, `SetPermission`, and the `Changed`
/// signal it sends for every write with the whole row of the resource.
#[derive(Clone, Default)]
struct PermissionStore {
    rows: Arc<Mutex<Rows>>,
    /// How many writes the unidentified caller's screenshot entry has had, by anyone.
    unidentified_writes: Arc<Mutex<usize>>,
}

impl PermissionStore {
    /// What is stored for `app` under the screenshot portal's one resource.
    fn screenshot(&self, app: &str) -> Option<Vec<String>> {
        let rows = self.rows.lock().expect("the store's rows");
        rows.get(&("screenshot".to_owned(), "screenshot".to_owned()))
            .and_then(|row| row.get(app).cloned())
    }

    /// How many writes the unidentified caller's screenshot entry has had.
    fn unidentified_writes(&self) -> usize {
        *self.unidentified_writes.lock().expect("the store's count")
    }

    /// Wait until `app`'s screenshot entry is `expected`, or panic naming `what` at the deadline.
    ///
    /// The wait yields to the executor: the store's connection serves the backend's calls on the thread that waits.
    async fn wait_for(&self, app: &str, expected: &[&str], what: &str) {
        let start = Instant::now();
        loop {
            let stored = self.screenshot(app);
            if stored.as_deref().is_some_and(|stored| stored == expected) {
                return;
            }
            assert!(start.elapsed() < DEADLINE, "{what}: `{app}` holds {stored:?}");
            async_io::Timer::after(Duration::from_millis(20)).await;
        }
    }
}

#[zbus::interface(name = "org.freedesktop.impl.portal.PermissionStore")]
impl PermissionStore {
    /// Every app's permissions for one resource; an error for a resource that has none, as the real store answers.
    async fn lookup(&self, table: String, id: String) -> fdo::Result<(HashMap<String, Vec<String>>, OwnedVariant)> {
        let rows = self.rows.lock().expect("the store's rows");
        let row = rows
            .get(&(table, id))
            .cloned()
            .ok_or_else(|| fdo::Error::Failed("No entry".to_owned()))?;
        let data = OwnedVariant::try_from(Variant::from("")).expect("a string is a value");
        Ok((row, data))
    }

    /// Store `permissions` for `app` and announce the resource's row.
    async fn set_permission(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        table: String,
        _create: bool,
        id: String,
        app: String,
        permissions: Vec<String>,
    ) -> fdo::Result<()> {
        if table == "screenshot" && id == "screenshot" && app.is_empty() {
            *self.unidentified_writes.lock().expect("the store's count") += 1;
        }
        let row = {
            let mut rows = self.rows.lock().expect("the store's rows");
            let row = rows.entry((table.clone(), id.clone())).or_default();
            row.insert(app, permissions);
            row.clone()
        };
        Self::changed(&emitter, &table, &id, false, Variant::from(""), row)
            .await
            .map_err(|error| fdo::Error::Failed(error.to_string()))
    }

    /// A resource's row changed.
    #[zbus(signal)]
    async fn changed(
        emitter: &SignalEmitter<'_>,
        table: &str,
        id: &str,
        deleted: bool,
        data: Variant<'_>,
        permissions: HashMap<String, Vec<String>>,
    ) -> zbus::Result<()>;
}

/// The store on `bus`, served under its well-known name until the returned connection is dropped.
async fn serve_store(bus: &Bus, store: &PermissionStore) -> Connection {
    Builder::address(bus.address())
        .name(STORE_NAME)
        .serve_at(STORE_PATH, store.clone())
        .build()
        .await
        .expect("the store connects to the private bus")
}

/// Write `answer` for `app` under the screenshot resource, as the frontend or another program writes it.
async fn write(store: &Proxy<'_>, app: &str, answer: &str) {
    store
        .call_method("SetPermission", &("screenshot", true, "screenshot", app, vec![answer]))
        .await
        .expect("SetPermission answers");
}

/// What a non-interactive screenshot request from a caller with no app id does with the store, in xdg-desktop-portal
/// (`get_permission` in `desktop-portal/screenshot.c` at flatpak/xdg-desktop-portal 58e715e4b, lines 116-247): the
/// entry for `""` is looked up; `yes` and `no` answer without asking; otherwise the user is asked (`allow` is the
/// answer), and the answer is stored only when there was no entry. Answers whether the user was asked, and the grant.
async fn unidentified_screenshot(store: &Proxy<'_>, allow: bool) -> (bool, bool) {
    let entry = store
        .call::<_, _, (HashMap<String, Vec<String>>, OwnedVariant)>("Lookup", &("screenshot", "screenshot"))
        .await
        .ok()
        .and_then(|(row, _)| row.get("").cloned());
    match entry
        .as_deref()
        .map(|entry| entry.iter().map(String::as_str).collect::<Vec<_>>())
        .as_deref()
    {
        Some(["yes"]) => (false, true),
        Some(["no"]) => (false, false),
        Some(["ask"]) => (true, allow),
        _ => {
            write(store, "", if allow { "yes" } else { "no" }).await;
            (true, allow)
        }
    }
}

/// xdg-desktop-portal stores the Screenshot answer under the caller's app id when the store has none for it, and an
/// unsandboxed caller whose app id cannot be found has the app id `""`, which every such program shares. One Allow
/// would be a standing grant for all of them. The frontend stores nothing for an entry that says `ask`, so a backend
/// whose bus is the session's writes `ask` there at start: an Allow then writes nothing, and the next unidentified
/// request is asked again. An entry another program deletes or writes is put back to `ask` once the store says it
/// changed. Other apps' answers are left alone.
#[test]
fn keeps_an_unidentified_callers_screenshot_answer_at_ask() {
    bounded::within("keeping the unidentified screenshot entry at ask", LIMIT, || {
        let bus = Bus::start();
        let directory = scratch("activation-unidentified");
        let store = PermissionStore::default();
        zbus::block_on(async {
            let _store = serve_store(&bus, &store).await;
            let mut backend = Backend::start_with(&bus, &directory, &[BUS_OWNED]);
            let connection = caller(&bus).await;
            wait_for_name(&connection, &mut backend).await;
            store
                .wait_for("", &["ask"], "the backend sets the unidentified entry to ask at start")
                .await;
            let writes = store.unidentified_writes();

            // An unidentified request the user allows, and at once a second one: both are asked, and nothing is
            // written between them.
            let frontend = Proxy::new(&connection, STORE_NAME, STORE_PATH, STORE_NAME)
                .await
                .expect("the store proxy");
            assert_eq!(
                unidentified_screenshot(&frontend, true).await,
                (true, true),
                "the first request is asked and allowed"
            );
            assert_eq!(
                unidentified_screenshot(&frontend, false).await,
                (true, false),
                "the second request is asked again, not answered from the first Allow"
            );
            assert_eq!(
                store.unidentified_writes(),
                writes,
                "an Allow writes nothing for every unidentified program"
            );

            // Another program writes the entry: it goes back to ask.
            write(&frontend, "", "yes").await;
            store
                .wait_for(
                    "",
                    &["ask"],
                    "an Allow stored for every unidentified program goes back to ask",
                )
                .await;
            write(&frontend, "org.example.Shooter", "yes").await;
            write(&frontend, "", "no").await;
            store
                .wait_for(
                    "",
                    &["ask"],
                    "a Deny stored for every unidentified program goes back to ask",
                )
                .await;
            assert_eq!(
                store.screenshot("org.example.Shooter"),
                Some(vec!["yes".to_owned()]),
                "an identified app's answer is its own and stays"
            );
        });
    });
}

/// A backend the guardian did not say owns the bus (a nested session on the host's bus, or a bus activation) leaves
/// the permission store alone: on the host's bus it is the host desktop's, and so is its answer for `""`.
#[test]
fn on_a_bus_that_is_not_the_sessions_the_permission_store_is_left_alone() {
    bounded::within("leaving the host's permission store alone", LIMIT, || {
        let bus = Bus::start();
        let directory = scratch("activation-inherited");
        let store = PermissionStore::default();
        zbus::block_on(async {
            let _store = serve_store(&bus, &store).await;
            let mut backend = Backend::start(&bus, &directory);
            let connection = caller(&bus).await;
            wait_for_name(&connection, &mut backend).await;
            let frontend = Proxy::new(&connection, STORE_NAME, STORE_PATH, STORE_NAME)
                .await
                .expect("the store proxy");
            // The host desktop's answer, written after the backend started.
            write(&frontend, "", "yes").await;
            // Long enough for a backend that watched the store to have answered both the start and the write.
            async_io::Timer::after(Duration::from_secs(1)).await;
            assert_eq!(
                store.screenshot(""),
                Some(vec!["yes".to_owned()]),
                "the host's answer stays"
            );
            assert_eq!(
                store.unidentified_writes(),
                1,
                "the backend wrote nothing; the one write is the host's"
            );
            assert!(backend.exited().is_none(), "the backend is still serving");
        });
    });
}
