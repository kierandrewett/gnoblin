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
    /// Start the binary with the session bus given and no compositor IPC reachable.
    fn start(bus: &Bus, directory: &Path) -> Backend {
        let child = Command::new(env!("CARGO_BIN_EXE_xdg-desktop-portal-gnoblin"))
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
fn refuses_capture_without_a_shell_and_keeps_serving() {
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
                .expect_err("a capture with no shell is refused");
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

/// One table's rows: resource id, then app id, then the permissions stored for it.
type Rows = HashMap<(String, String), HashMap<String, Vec<String>>>;

/// xdg-permission-store as the portal frontend and this backend use it: `SetPermission`, and the `Changed` signal it
/// sends for every write with the whole row of the resource.
#[derive(Clone, Default)]
struct PermissionStore {
    rows: Arc<Mutex<Rows>>,
}

impl PermissionStore {
    /// What is stored for `app` under the screenshot portal's one resource.
    fn screenshot(&self, app: &str) -> Option<Vec<String>> {
        let rows = self.rows.lock().expect("the store's rows");
        rows.get(&("screenshot".to_owned(), "screenshot".to_owned()))
            .and_then(|row| row.get(app).cloned())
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

/// xdg-desktop-portal stores the Screenshot answer under the caller's app id when the store has none for it, and an
/// unsandboxed caller whose app id cannot be found has the app id `""`, which every such program shares. One Allow
/// would be a standing grant for all of them. The frontend stores nothing for an entry that says `ask`, so the backend
/// keeps that entry at `ask`: at start, and after any write that changes it. Other apps' answers are left alone.
#[test]
fn keeps_an_unidentified_callers_screenshot_answer_at_ask() {
    bounded::within("keeping the unidentified screenshot entry at ask", LIMIT, || {
        let bus = Bus::start();
        let directory = scratch("activation-unidentified");
        let store = PermissionStore::default();
        zbus::block_on(async {
            let _store = Builder::address(bus.address())
                .name(STORE_NAME)
                .serve_at(STORE_PATH, store.clone())
                .build()
                .await
                .expect("the store connects to the private bus");
            let mut backend = Backend::start(&bus, &directory);
            let connection = caller(&bus).await;
            wait_for_name(&connection, &mut backend).await;
            store
                .wait_for("", &["ask"], "the backend sets the unidentified entry to ask at start")
                .await;

            // What the frontend writes after the user answers an unidentified caller's first request.
            let frontend = Proxy::new(&connection, STORE_NAME, STORE_PATH, STORE_NAME)
                .await
                .expect("the store proxy");
            let write = async |app: &str, answer: &str| {
                frontend
                    .call_method("SetPermission", &("screenshot", true, "screenshot", app, vec![answer]))
                    .await
                    .expect("SetPermission answers");
            };
            write("", "yes").await;
            store
                .wait_for(
                    "",
                    &["ask"],
                    "an Allow stored for every unidentified program goes back to ask",
                )
                .await;
            write("org.example.Shooter", "yes").await;
            write("", "no").await;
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
