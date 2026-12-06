//! The opt-in `visual-bell` plugin: with no `visual-bell` section a rung bell flashes nothing (the old default), `visual-bell
//! true` flashes every output, `visual-bell type="frame-flash"` is read from its own section, and the old
//! `compositor.visual-bell` keys load with a warning that says what to write instead.
//!
//! A bell is rung the way an application rings it (`xdg_system_bell_v1`), and a flash is read from the compositor's tree: the
//! plugin's buffer node labelled `visual bell`.

use std::path::Path;
use std::time::Duration;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::xdg::system_bell::v1::client::xdg_system_bell_v1::XdgSystemBellV1;

use super::bundled_plugins::start;
use super::desktop_windows::label_prop;
use super::support::native_plugin::Gnoblin;
use super::support::snapshot;

/// How long a test watches for a flash that must not come. A flash lasts 150 ms, so the tree is read often.
const QUIET: Duration = Duration::from_millis(1500);

struct Ringing;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Ringing {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

wayland_client::delegate_noop!(Ringing: ignore XdgSystemBellV1);

/// A Wayland client that rings the system bell, as an application does.
struct Ringer {
    _connection: Connection,
    queue: EventQueue<Ringing>,
    bell: XdgSystemBellV1,
}

impl Ringer {
    fn connect(socket: &Path) -> Self {
        let stream = std::os::unix::net::UnixStream::connect(socket).expect("the session is listening");
        let connection = Connection::from_socket(stream).expect("a client connection");
        let (globals, queue) = registry_queue_init::<Ringing>(&connection).expect("the global list");
        let bell: XdgSystemBellV1 = globals
            .bind(&queue.handle(), 1..=1, ())
            .expect("the session advertises xdg_system_bell_v1");
        Self {
            _connection: connection,
            queue,
            bell,
        }
    }

    fn ring(&mut self) {
        self.bell.ring(None);
        self.queue.roundtrip(&mut Ringing).expect("the ring is delivered");
    }
}

/// The `band` of each flash node the tree holds now: one per flash.
fn flashes(session: &Gnoblin) -> Vec<String> {
    snapshot(&session.ipc())
        .iter()
        .filter(|node| node.class == "buffer" && label_prop(node) == "visual bell")
        .map(|node| {
            node.props
                .iter()
                .find(|prop| prop.key == "band")
                .map(|prop| prop.value_text.clone())
                .unwrap_or_default()
        })
        .collect()
}

/// Rings the bell until a flash shows (a ring before the plugin subscribed is not heard), up to the session's wait, and
/// returns the bands of the flash nodes it saw.
fn ring_until_flash(session: &mut Gnoblin) -> Vec<String> {
    let mut ringer = Ringer::connect(&session.wayland());
    let mut seen = Vec::new();
    session.wait_for("a rung bell flashes", |session| {
        ringer.ring();
        (0..20).any(|_| {
            std::thread::sleep(Duration::from_millis(5));
            seen = flashes(session);
            !seen.is_empty()
        })
    });
    seen
}

/// Rings the bell a few times and checks for `QUIET` that no flash shows.
fn assert_no_flash(session: &mut Gnoblin) {
    let mut ringer = Ringer::connect(&session.wayland());
    let until = std::time::Instant::now() + QUIET;
    while std::time::Instant::now() < until {
        ringer.ring();
        for _ in 0..10 {
            assert_eq!(
                flashes(session),
                Vec::<String>::new(),
                "a bell flashed\n{}",
                session.log_text()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn with_no_visual_bell_section_a_rung_bell_never_flashes() {
    let (_prefix, mut session) = start("");
    assert_no_flash(&mut session);
    assert!(
        !session.log_text().contains("visual-bell: "),
        "the opt-in plugin ran with no section\n{}",
        session.log_text()
    );
}

#[test]
fn visual_bell_true_flashes_every_output_and_the_flash_goes() {
    let (_prefix, mut session) = start("visual-bell true\n");
    session.wait_log("the plugin flashes the whole screen", |line| {
        line.contains("visual-bell: Fullscreen flash")
    });
    let bands = ring_until_flash(&mut session);
    assert!(
        bands.iter().all(|band| band == "overlay"),
        "a whole-screen flash is at the overlay band, over every bar: {bands:?}"
    );
    session.wait_for("the flash fades and its node goes", |session| {
        flashes(session).is_empty()
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn the_type_is_read_from_the_plugins_own_section_written_as_a_property() {
    let (_prefix, mut session) = start("visual-bell type=\"frame-flash\"\n");
    session.wait_log("the plugin flashes the focused window", |line| {
        line.contains("visual-bell: Frame flash")
    });
    // No window has focus, so a frame flash shows nothing.
    assert_no_flash(&mut session);
}

#[test]
fn the_old_compositor_keys_load_with_a_warning_that_says_what_to_write_and_flash_nothing() {
    let (_prefix, mut session) = start("compositor {\n    visual-bell true\n    visual-bell-type \"frame-flash\"\n}\n");
    for (what, wanted) in [
        (
            "visual-bell names the section to write",
            "config.kdl:2:5: `compositor.visual-bell` is a removed key, and this line does nothing: the visual bell is the \
             bundled plugin `visual-bell`, off until its section exists: write `visual-bell true` at the top level",
        ),
        (
            "visual-bell-type names the property to write",
            "config.kdl:3:5: `compositor.visual-bell-type` is a removed key, and this line does nothing: the visual bell is the \
             bundled plugin `visual-bell`: write `visual-bell type=\"frame-flash\"` at the top level",
        ),
    ] {
        session.wait_log(what, |line| line.contains(wanted));
    }
    assert_no_flash(&mut session);
}
