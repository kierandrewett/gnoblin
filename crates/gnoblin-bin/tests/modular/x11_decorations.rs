//! Who draws an X11 window's frame, in a real session: the shipped binary with every bundled plugin, the session's own Xwayland
//! and an X11 client over a real connection.
//!
//! X11 has no decoration protocol. A toolkit that draws its own title bar says so in `_MOTIF_WM_HINTS` (GTK and Qt set
//! `decorations` to none on a window with a header bar), and a window manager that frames such a window anyway puts a second
//! title bar over the client's own.
//!
//! # Failure modes
//!
//! 1. **A window that draws its own frame is framed.** Every X11 window was `server` while a plugin drew decorations, whatever
//!    its Motif hints said. Covered by `an_x11_window_that_asks_for_no_decorations_is_left_bare`.
//! 2. **A window that sets the hints after it mapped keeps the frame it had** (or one that asks for the frame stays bare). Covered by
//!    `an_x11_window_that_changes_its_hints_after_it_mapped_is_framed_or_not_as_it_says_now`.

use std::time::{Duration, Instant};

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::client_dnd::x11_session;
use crate::desktop_windows::{titlebar_of, window_of};
use crate::support::native_plugin::Gnoblin;
use crate::support::snapshot;

/// How long a wait for the X server lasts before the test fails.
const TIMEOUT: Duration = Duration::from_secs(10);

/// How long a window must hold still to count as staying bare.
const QUIET: Duration = Duration::from_millis(1500);

/// `MWM_DECOR_ALL`: the window manager draws its decorations.
const MWM_DECOR_ALL: u32 = 1;

/// `MWM_HINTS_DECORATIONS`, the flag that says the `decorations` field of `_MOTIF_WM_HINTS` is set.
const MWM_HINTS_DECORATIONS: u32 = 2;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _MOTIF_WM_HINTS,
        _NET_WM_STATE,
        _NET_WM_STATE_MODAL,
        WM_TRANSIENT_FOR,
        _NET_WM_NAME,
        UTF8_STRING,
    }
}

/// One X11 client with one window.
pub(super) struct Client {
    connection: RustConnection,
    atoms: Atoms,
    window: Window,
}

impl Client {
    /// Connects to `display` and maps a 400x300 window named `name` (its `WM_NAME`, `_NET_WM_NAME` and both halves of its
    /// `WM_CLASS`). `decorations` is the value of the Motif hints' `decorations` field the window sets before it maps, or `None`
    /// to set no hints.
    pub(super) fn map(display: &str, name: &str, decorations: Option<u32>) -> Self {
        Self::map_with(display, name, |client| {
            if let Some(decorations) = decorations {
                client.set_decorations(decorations);
            }
        })
    }

    /// Maps a window named `name` that is a dialog of `parent` (its `WM_TRANSIENT_FOR`), with `_NET_WM_STATE_MODAL` set before
    /// it maps when `modal`.
    pub(super) fn map_dialog(display: &str, name: &str, parent: &Client, modal: bool) -> Self {
        Self::map_with(display, name, |client| {
            client
                .connection
                .change_property32(
                    PropMode::REPLACE,
                    client.window,
                    client.atoms.WM_TRANSIENT_FOR,
                    AtomEnum::WINDOW,
                    &[parent.window],
                )
                .expect("the transient parent");
            if modal {
                client
                    .connection
                    .change_property32(
                        PropMode::REPLACE,
                        client.window,
                        client.atoms._NET_WM_STATE,
                        AtomEnum::ATOM,
                        &[client.atoms._NET_WM_STATE_MODAL],
                    )
                    .expect("the modal state");
            }
        })
    }

    /// Asks the window manager to set or clear `_NET_WM_STATE_MODAL` on this mapped window, as a toolkit does: with a client
    /// message to the root window.
    pub(super) fn set_modal(&self, modal: bool) {
        let root = self.connection.setup().roots[0].root;
        let event = ClientMessageEvent::new(
            32,
            self.window,
            self.atoms._NET_WM_STATE,
            [u32::from(modal), self.atoms._NET_WM_STATE_MODAL, 0, 1, 0],
        );
        self.connection
            .send_event(
                false,
                root,
                EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                event,
            )
            .expect("the state message");
        self.connection.flush().expect("a flush");
    }

    /// Creates the window, lets `before_map` set what the client sets before it maps, and maps it.
    fn map_with(display: &str, name: &str, before_map: impl FnOnce(&Self)) -> Self {
        let deadline = Instant::now() + TIMEOUT;
        let (connection, screen) = loop {
            match RustConnection::connect(Some(display)) {
                Ok(connected) => break connected,
                Err(error) => {
                    assert!(Instant::now() < deadline, "no X11 connection to {display}: {error}");
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        };
        let screen = &connection.setup().roots[screen];
        let (root, white) = (screen.root, screen.white_pixel);
        let atoms = Atoms::new(&connection)
            .expect("an atom request")
            .reply()
            .expect("the atoms");
        let window = connection.generate_id().expect("a window id");
        connection
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                root,
                0,
                0,
                400,
                300,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new().background_pixel(white),
            )
            .expect("a window");
        connection
            .change_property8(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_NAME,
                AtomEnum::STRING,
                name.as_bytes(),
            )
            .expect("its name");
        connection
            .change_property8(
                PropMode::REPLACE,
                window,
                atoms._NET_WM_NAME,
                atoms.UTF8_STRING,
                name.as_bytes(),
            )
            .expect("its name");
        let class = format!("{name}\0{name}\0");
        connection
            .change_property8(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_CLASS,
                AtomEnum::STRING,
                class.as_bytes(),
            )
            .expect("its class");
        let client = Self {
            connection,
            atoms,
            window,
        };
        before_map(&client);
        client.connection.map_window(window).expect("a map");
        client.connection.flush().expect("a flush");
        client
    }

    /// Sets `_MOTIF_WM_HINTS` to `decorations`: 0 is "no decorations at all" and [`MWM_DECOR_ALL`] "all the window manager draws".
    fn set_decorations(&self, decorations: u32) {
        let hints = [MWM_HINTS_DECORATIONS, 0, decorations, 0, 0];
        self.connection
            .change_property32(
                PropMode::REPLACE,
                self.window,
                self.atoms._MOTIF_WM_HINTS,
                self.atoms._MOTIF_WM_HINTS,
                &hints,
            )
            .expect("the Motif hints");
        self.connection.flush().expect("a flush");
    }
}

/// The `decoration` the tree publishes on the window of `app`; a value at its default (`client`) is not carried in a snapshot.
fn decoration_of(session: &Gnoblin, app: &str) -> String {
    snapshot(&session.ipc())
        .into_iter()
        .find(|node| node.class == "window" && node.app_id == app)
        .and_then(|node| node.props.into_iter().find(|prop| prop.key == "decoration"))
        .map_or_else(|| "client".to_owned(), |prop| prop.value_text)
}

/// Waits until the tree holds a window of `app` that is framed: it is `server` and its titlebar is drawn.
fn wait_framed(session: &mut Gnoblin, app: &str) {
    session.wait_for(&format!("{app} is `server` and has its titlebar"), |session| {
        decoration_of(session, app) == "server" && titlebar_of(session, app).is_some()
    });
}

/// Waits until `app`'s window is in the tree and bare (`client`, no titlebar), and holds so for [`QUIET`].
fn wait_bare(session: &mut Gnoblin, app: &str) {
    session.wait_for(&format!("{app} has a window that is `client`"), |session| {
        window_of(session, app).is_some() && decoration_of(session, app) == "client"
    });
    std::thread::sleep(QUIET);
    assert_eq!(decoration_of(session, app), "client", "{app} stayed `client`");
    assert!(titlebar_of(session, app).is_none(), "{app} has no titlebar");
}

#[test]
fn an_x11_window_that_says_nothing_is_framed() {
    let Some((_prefix, mut session, display)) = x11_session() else {
        return;
    };
    let _client = Client::map(&display, "x11plain", None);
    wait_framed(&mut session, "x11plain");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn an_x11_window_that_asks_for_no_decorations_is_left_bare() {
    let Some((_prefix, mut session, display)) = x11_session() else {
        return;
    };
    // The window that draws its own frame next to one that does not: only the second is framed.
    let _own = Client::map(&display, "x11own", Some(0));
    let _plain = Client::map(&display, "x11other", None);
    wait_framed(&mut session, "x11other");
    wait_bare(&mut session, "x11own");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn an_x11_window_that_changes_its_hints_after_it_mapped_is_framed_or_not_as_it_says_now() {
    let Some((_prefix, mut session, display)) = x11_session() else {
        return;
    };
    let client = Client::map(&display, "x11late", None);
    wait_framed(&mut session, "x11late");

    client.set_decorations(0);
    session.wait_for("x11late is `client` once it says it draws its own", |session| {
        decoration_of(session, "x11late") == "client" && titlebar_of(session, "x11late").is_none()
    });

    client.set_decorations(MWM_DECOR_ALL);
    wait_framed(&mut session, "x11late");
    assert!(session.exited().is_none(), "{}", session.log_text());
}
