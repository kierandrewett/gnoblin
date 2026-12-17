//! Windows that size in steps, as terminals do, driven with the virtual pointer and keyboard in a session of the bundled plugins.
//!
//! A Wayland terminal commits the largest size in whole character cells that fits its configure, unless the configure says it is
//! maximised, fullscreen or tiled on an edge, where it fills the size and pads its cells. An X11 terminal states its base size, its
//! least size and its cell (`WM_NORMAL_HINTS`) and expects to be sized in cells. The test client draws in cells of 6 by 13
//! ([`Mapper::answer_in_cells`], or [`CellClient`] on a thread of its own where a frame must not wait on the test); foot and xterm,
//! when they are installed, are run for real.
//!
//! # Failure modes
//!
//! 1. **The window keeps a size its client never drew.** A terminal acknowledges a configure and keeps its size until the next cell:
//!    the window node held the size the plugin wrote, so the frame, the effects and every plugin that reads the window used a size
//!    nobody drew. Covered by `a_terminal_resized_from_its_top_left_holds_its_far_corner_and_its_frame_on_what_it_drew` and
//!    `foot_resized_from_its_top_left_holds_its_far_corner_and_has_the_size_it_drew`.
//! 2. **The held side moves during the drag.** A drag that moves the left or top side placed the window for the size it asked while
//!    the terminal still drew the old one, so the far side followed the pointer within a cell, and showed the next cell's size at
//!    the old place when the terminal crossed into it (gnoblin-s70n). Covered by
//!    `a_stepped_window_keeps_its_held_edges_in_every_frame_of_a_left_top_and_corner_drag` and
//!    `foot_keeps_its_held_edges_in_every_frame_of_a_left_top_and_corner_drag`, which copy every frame the compositor draws
//!    ([`FrameRecorder`]) and find each held edge where it was in every one.
//! 3. **A snapped terminal is smaller than its zone.** A snap was configured as a floating window, so the terminal rounded down.
//!    Covered by `a_terminal_snapped_to_the_left_half_is_told_its_outer_edges_are_tiled_and_fills_the_zone`.
//! 4. **An X11 terminal is resized off its cells, below its least size.** Its hints never reached the plugins. Covered by
//!    `an_x11_terminal_resized_by_a_drag_lands_on_its_cells_and_stops_at_its_least_size` and
//!    `xterm_resized_by_a_drag_lands_on_its_cells`.

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use x11rb::connection::Connection as _;
use x11rb::properties::WmSizeHints;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt as _, CreateWindowAux, PropMode, Window as XWindowId, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::support::frames::{CellClient, FrameRecorder};
use crate::support::native_plugin::{Gnoblin, Home, Launch, Pointer, Prefix, Typist};
use crate::support::{Mapper, Watcher, snapshot};

use super::bundled_plugins::FOUR;
use super::client_dnd::{placed, x11_session};
use super::desktop_windows::{NO_PINGS, SCREEN, cursor_shape, open, rect_of, wait_focused, window_of};

/// The right pointer button.
const BUTTON_RIGHT: u32 = 0x111;
/// The left pointer button.
const BUTTON_LEFT: u32 = 0x110;
/// The keyboard's F8 and Escape keys.
const KEY_F8: u32 = 66;
const KEY_ESCAPE: u32 = 1;

/// The character cell the test client draws in.
const CELL: (i32, i32) = (6, 13);

/// `xdg_toplevel.state` values.
const TILED_LEFT: u32 = 5;
const TILED_RIGHT: u32 = 6;
const TILED_TOP: u32 = 7;
const TILED_BOTTOM: u32 = 8;

type Rect4 = (f64, f64, f64, f64);

/// A session of the bundled plugins with the workspaces `1` to `4`, waited on until its last plugins run.
fn start() -> (Prefix, Gnoblin) {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let home = Home::new();
    home.write("config/gnoblin/config.kdl", &format!("{NO_PINGS}{FOUR}"));
    let mut session = Gnoblin::launch(home, Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    for plugin in ["media-keys", "window-state", "workspace-switcher"] {
        session.wait_log(&format!("the plugin {plugin} runs"), |line| {
            line.contains(&format!("the plugin {plugin} runs from "))
        });
    }
    (prefix, session)
}

/// The width of the titlebar `window-frames` draws over the window of `app`: the plugin's buffer under the window's node, above it.
fn titlebar_width(session: &Gnoblin, app: &str) -> Option<f64> {
    let window = window_of(session, app)?;
    let value = |node: &gnoblin_proto::tree::snapshot_node::Properties, key: &str| {
        node.props
            .iter()
            .find(|prop| prop.key == key)
            .map(|prop| prop.value_double)
    };
    snapshot(&session.ipc())
        .into_iter()
        .find(|node| node.class == "buffer" && node.parent == window.id && value(node, "y").is_some_and(|y| y < 0.0))
        .and_then(|node| value(&node, "width"))
}

/// A drag of the terminal `cells` with `Super` and the right button from its top-left quarter, up and to the left: it moves the
/// window's left and top sides and holds its far corner.
struct CornerDrag {
    pointer: Pointer,
    press: (u32, u32),
    /// The window's size at the press: the drag asks for that and as much again as the pointer has travelled each way.
    size: (i32, i32),
    /// Where the window's far corner is held.
    far: (f64, f64),
    /// The size the terminal drew last.
    drawn: (i32, i32),
}

impl CornerDrag {
    /// Moves the pointer `travel` pixels up and to the left of the press, lets the terminal answer every configure, and waits
    /// until the last one names the size the drag asks for there and the window has the size the terminal drew with its far
    /// corner held. The window as it was before the motion is no answer: the plugin hears the motion after the pointer's round
    /// trip, and its configure comes later still. Returns the rectangle.
    fn step(&mut self, session: &mut Gnoblin, client: &mut Mapper, travel: u32) -> Rect4 {
        let at = (self.press.0 - travel, self.press.1 - travel);
        let grown = i32::try_from(travel).expect("a travel of a few pixels");
        let asks = (self.size.0 + grown, self.size.1 + grown);
        self.pointer.move_to(at.0, at.1);
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            // The round trip of an answer can bring the next configure, which the next pass answers.
            let answered = client.answer_in_cells(0, CELL);
            if let Some(size) = answered {
                self.drawn = size;
            }
            let asked = client
                .configure_log(0)
                .last()
                .map(|&(width, height, _)| (width, height));
            let rect = rect_of(session, "cells").expect("the window");
            if answered.is_none()
                && asked == Some(asks)
                && (rect.2, rect.3) == (f64::from(self.drawn.0), f64::from(self.drawn.1))
                && (rect.0 + rect.2, rect.1 + rect.3) == self.far
            {
                return rect;
            }
            assert!(
                Instant::now() < deadline && session.exited().is_none(),
                "the window never had the size the terminal drew ({:?}) for {asks:?} with its far corner at {:?}, with the \
                 pointer at {at:?}: it is at {rect:?}, configured {asked:?}",
                self.drawn,
                self.far
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn a_terminal_resized_from_its_top_left_holds_its_far_corner_and_its_frame_on_what_it_drew() {
    // gnoblin-743: a terminal that kept its size until the next cell left the window node at the size the drag asked for, so the
    // titlebar was wider than what it drew, and the window moved with the pointer while the terminal did not grow: its right and
    // bottom sides jittered by up to a cell.
    let (_prefix, mut session) = start();
    let mut client = open(&mut session, "cells", (420, 260));
    wait_focused(&mut session, "cells");
    let (x, y, width, height) = rect_of(&session, "cells").expect("the window");
    let far = (x + width, y + height);
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let mut keys = Typist::connect(&session.wayland());
    let press = ((x + 30.0) as u32, (y + 30.0) as u32);
    pointer.move_to(press.0, press.1);
    keys.hold_super();
    pointer.button(BUTTON_RIGHT, true);
    let mut drag = CornerDrag {
        pointer,
        press,
        size: (420, 260),
        far,
        drawn: (420, 260),
    };
    // Up and to the left into the next column: the window grows by a cell once the terminal draws one. The first motion goes
    // three pixels each way, past the drag's threshold (a motion short of it asks for nothing), then a pixel at a time.
    for travel in 3..=7 {
        drag.step(&mut session, &mut client, travel);
    }
    assert_eq!(
        drag.drawn,
        (426, 260),
        "seven pixels are one more column and no more rows"
    );
    // Four more pixels stay within that column and row: the terminal draws the same size, and the window settles where it was.
    // Whether any frame drew it elsewhere meanwhile is what `held_edges_stay_put_in_every_frame` copies every frame for.
    for travel in 8..=11 {
        drag.step(&mut session, &mut client, travel);
    }
    drag.pointer.button(BUTTON_RIGHT, false);
    keys.release_super();
    // The window is read once the plugin has ended the drag, which clears its `resize_edges`.
    wait_resize_edges(&mut session, "cells", &[], "once the drag is let go");
    let mut drawn = drag.drawn;
    session.wait_for("the titlebar is as wide as what the terminal drew", |session| {
        // The terminal answers whatever the release configures, as it would.
        if let Some(size) = client.answer_in_cells(0, CELL) {
            drawn = size;
        }
        titlebar_width(session, "cells") == Some(f64::from(drawn.0))
    });
    assert_eq!(
        rect_of(&session, "cells"),
        Some((far.0 - 426.0, far.1 - 260.0, 426.0, 260.0)),
        "the window ends with the size the terminal drew, its far corner where it was"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_terminal_snapped_to_the_left_half_is_told_its_outer_edges_are_tiled_and_fills_the_zone() {
    // gnoblin-743: a window snapped to a screen edge was configured as a floating one, so a terminal rounded the zone down to whole
    // cells and left a gap at its right and bottom. It is told the zone's edges that lie on the work area's are tiled, so it fills
    // the zone; dragged away, it is told none.
    let (_prefix, mut session) = start();
    let mut client = open(&mut session, "cells", (420, 260));
    wait_focused(&mut session, "cells");
    let (x, y, width, _) = rect_of(&session, "cells").expect("the window");
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let mut keys = Typist::connect(&session.wayland());
    let press = ((x + width / 2.0) as u32, (y + 40.0) as u32);
    pointer.move_to(press.0, press.1);
    keys.hold_super();
    pointer.button(BUTTON_LEFT, true);
    for step in 1..=10 {
        pointer.move_to(press.0 - (press.0 - 1) * step / 10, press.1);
    }
    pointer.button(BUTTON_LEFT, false);
    keys.release_super();
    let mut zone = None;
    session.wait_for("the snapped terminal fills the left half of the work area", |session| {
        client.answer_in_cells(0, CELL);
        let Some(&(width, height, ref states)) = client.configure_log(0).last() else {
            return false;
        };
        zone = Some((width, height, states.clone()));
        rect_of(session, "cells").is_some_and(|rect| {
            rect.0 == 0.0
                && (rect.2, rect.3) == (f64::from(width), f64::from(height))
                && rect.2 == (f64::from(SCREEN.0) / 2.0).floor()
        })
    });
    let (_, _, states) = zone.expect("the snap's configure");
    for edge in [TILED_LEFT, TILED_TOP, TILED_BOTTOM] {
        assert!(
            states.contains(&edge),
            "an edge on the work area's is tiled: {states:?}"
        );
    }
    assert!(
        !states.contains(&TILED_RIGHT),
        "the edge beside the other half is not told tiled: {states:?}"
    );

    // Dragged away by its middle, the window floats again and is told no tiled edge.
    let (x, y, width, _) = rect_of(&session, "cells").expect("the window");
    let press = ((x + width / 2.0) as u32, (y + 40.0) as u32);
    pointer.move_to(press.0, press.1);
    keys.hold_super();
    pointer.button(BUTTON_LEFT, true);
    for step in 1..=10 {
        pointer.move_to(press.0 + 20 * step, press.1 + 10 * step);
    }
    pointer.button(BUTTON_LEFT, false);
    keys.release_super();
    session.wait_for("the window dragged away is told no tiled edge", |_| {
        client.answer_in_cells(0, CELL);
        client
            .states(0)
            .iter()
            .all(|state| !matches!(state, TILED_LEFT..=TILED_BOTTOM))
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// An X11 window that states its sizes as a terminal does (`WM_NORMAL_HINTS`): base 4 by 4, cells of 6 by 13, at least 64 by 30.
struct CellWindow {
    connection: RustConnection,
    window: XWindowId,
}

impl CellWindow {
    fn map(display: &str, name: &str, size: (u16, u16)) -> Self {
        let deadline = Instant::now() + Duration::from_secs(10);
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
        let window = connection.generate_id().expect("a window id");
        connection
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                root,
                0,
                0,
                size.0,
                size.1,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new().background_pixel(white),
            )
            .expect("a window");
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
        let mut hints = WmSizeHints::new();
        hints.min_size = Some((64, 30));
        hints.base_size = Some((4, 4));
        hints.size_increment = Some((6, 13));
        hints
            .set_normal_hints(&connection, window)
            .expect("its size hints")
            .check()
            .expect("the size hints are set");
        connection.map_window(window).expect("a map");
        connection.flush().expect("a flush");
        Self { connection, window }
    }

    /// The window's size as the X server holds it.
    fn size(&self) -> (u16, u16) {
        let geometry = self
            .connection
            .get_geometry(self.window)
            .expect("a geometry request")
            .reply()
            .expect("the geometry");
        (geometry.width, geometry.height)
    }
}

/// Whether `size` is the base plus a whole number of cells on both axes.
fn on_cells((width, height): (u16, u16)) -> bool {
    (width - 4) % 6 == 0 && (height - 4) % 13 == 0
}

/// A Super+right-drag of the window under `press` by `travel`, a pixel at a time.
fn super_right_drag(session: &Gnoblin, press: (u32, u32), travel: (i32, i32)) {
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let mut keys = Typist::connect(&session.wayland());
    pointer.move_to(press.0, press.1);
    keys.hold_super();
    pointer.button(BUTTON_RIGHT, true);
    let steps = travel.0.abs().max(travel.1.abs()).max(1);
    for step in 1..=steps {
        let along = |total: i32, origin: u32| {
            (i64::from(origin) + i64::from(total) * i64::from(step) / i64::from(steps)) as u32
        };
        pointer.move_to(along(travel.0, press.0), along(travel.1, press.1));
        std::thread::sleep(Duration::from_millis(10));
    }
    pointer.button(BUTTON_RIGHT, false);
    keys.release_super();
}

#[test]
fn an_x11_terminal_resized_by_a_drag_lands_on_its_cells_and_stops_at_its_least_size() {
    // gnoblin-743: an X11 terminal's `WM_NORMAL_HINTS` never reached the plugins, so a drag sized it off its cells (the terminal then
    // pads a part of a cell) and below the least size it states.
    let Some((_prefix, mut session, display)) = x11_session() else {
        return;
    };
    let x11 = CellWindow::map(&display, "x11cells", (424, 264));
    let window = placed(&mut session, "x11cells");
    assert_eq!(x11.size(), (424, 264));
    // The node says the hints, in the order its \`size_hints\` holds them.
    session.wait_for("the window's node holds its size hints", |session| {
        snapshot(&session.ipc()).iter().any(|node| {
            node.id == window.id
                && node.props.iter().any(|prop| {
                    prop.key == "size_hints" && prop.value_list == [64.0, 30.0, 0.0, 0.0, 4.0, 4.0, 6.0, 13.0]
                })
        })
    });
    // From its bottom-right quarter, 23 pixels out on both axes: the nearest cells are 448 by 290.
    let press = (
        (window.x + window.width - 30.0) as u32,
        (window.y + window.height - 30.0) as u32,
    );
    super_right_drag(&session, press, (23, 23));
    session.wait_for("the drag lands on the terminal's cells", |_| x11.size() == (448, 290));
    assert!(on_cells(x11.size()));
    session.wait_for("the window node has the X11 window's size", |session| {
        rect_of(session, "x11cells").is_some_and(|rect| (rect.2, rect.3) == (448.0, 290.0))
    });
    // Pushed far in, it stops at the least size it states, not at the desktop's own floor of 100 by 80.
    let window = window_of(&session, "x11cells").expect("the window");
    let press = (
        (window.x + window.width - 20.0) as u32,
        (window.y + window.height - 20.0) as u32,
    );
    super_right_drag(&session, press, (-400, -260));
    session.wait_for("the drag stops at the least size the terminal states", |_| {
        x11.size() == (64, 30)
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Whether `program` is on `PATH`.
fn installed(program: &str) -> bool {
    let path = std::env::var("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|dir| dir.join(program).is_file())
}

/// A client process the test started, killed when the test ends.
struct Started(Child);

impl Drop for Started {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Starts `program` with `args` as a client of `session`: its Wayland socket, or its X11 `display` when one is given.
fn run_client(session: &Gnoblin, display: Option<&str>, program: &str, args: &[&str]) -> Started {
    let mut command = Command::new(program);
    for (key, value) in session.home().environment() {
        command.env(key, value);
    }
    match display {
        Some(display) => command.env("DISPLAY", display).env_remove("WAYLAND_DISPLAY"),
        None => command.env("WAYLAND_DISPLAY", session.wayland()).env_remove("DISPLAY"),
    };
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Started(
        command
            .spawn()
            .unwrap_or_else(|error| panic!("{program} starts: {error}")),
    )
}

/// The size of the toplevel surface node under the window of `app`: what its client drew.
fn surface_size(session: &Gnoblin, app: &str) -> Option<(f64, f64)> {
    let window = window_of(session, app)?;
    let value = |node: &gnoblin_proto::tree::snapshot_node::Properties, key: &str| {
        node.props
            .iter()
            .find(|prop| prop.key == key)
            .map_or(0.0, |prop| prop.value_double)
    };
    snapshot(&session.ipc())
        .into_iter()
        .find(|node| node.class == "surface" && node.parent == window.id)
        .map(|node| (value(&node, "width"), value(&node, "height")))
}

/// The edges the window of `app` lists in its node's `key`: `tiled_edges`, the edges it tells its client are tiled, or
/// `resize_edges`, the edges a resize of it moves.
fn listed_edges(session: &Gnoblin, app: &str, key: &str) -> Vec<String> {
    let Some(window) = window_of(session, app) else {
        return Vec::new();
    };
    snapshot(&session.ipc())
        .into_iter()
        .find(|node| node.id == window.id)
        .and_then(|node| node.props.into_iter().find(|prop| prop.key == key))
        .map(|prop| prop.value_texts)
        .unwrap_or_default()
}

/// Waits until the window of `app` has the size its client drew (its node and its surface node agree), its titlebar is as wide, and
/// `settled` holds for its rectangle, all of it unchanged for 300 ms: a drag's last motions may still be on their way. Fails naming
/// `what`, the rectangle, the surface's size and the titlebar's width.
fn wait_drawn(session: &mut Gnoblin, app: &str, what: &str, settled: impl Fn(Rect4) -> bool) -> Rect4 {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut held: Option<(Rect4, Instant)> = None;
    loop {
        let rect = rect_of(session, app);
        let surface = surface_size(session, app);
        let titlebar = titlebar_width(session, app);
        if let Some(rect) = rect
            && surface == Some((rect.2, rect.3))
            && titlebar == Some(rect.2)
            && settled(rect)
        {
            match held {
                Some((was, since)) if was == rect => {
                    if since.elapsed() >= Duration::from_millis(300) {
                        return rect;
                    }
                }
                _ => held = Some((rect, Instant::now())),
            }
        } else {
            held = None;
        }
        assert!(
            Instant::now() < deadline && session.exited().is_none(),
            "never reached: {what}: the window is at {rect:?}, its client drew {surface:?}, its titlebar is {titlebar:?} wide"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A drag of `button` from `press` by `travel`, a pixel at a time, with `Super` held when `with_super` says. A press on a frame's
/// resize handle (`on_handle`) waits until the handle shows its resize cursor.
fn drag(session: &Gnoblin, button: u32, with_super: bool, on_handle: bool, press: (u32, u32), travel: (i32, i32)) {
    let (mut pointer, mut keys) = press_and_move(session, button, with_super, on_handle, press, travel);
    pointer.button(button, false);
    if with_super {
        keys.release_super();
    }
}

/// The start of a [`drag`]: `button` pressed at `press` and moved by `travel`, still held. Returns the pointer that holds it and the
/// keyboard that holds `Super` when `with_super` says.
fn press_and_move(
    session: &Gnoblin,
    button: u32,
    with_super: bool,
    on_handle: bool,
    press: (u32, u32),
    travel: (i32, i32),
) -> (Pointer, Typist) {
    let mut pointer = Pointer::connect(&session.wayland(), SCREEN);
    let mut keys = Typist::connect(&session.wayland());
    pointer.move_to(press.0.saturating_add(40), press.1);
    pointer.move_to(press.0, press.1);
    if with_super {
        keys.hold_super();
    }
    if on_handle {
        // The handle has the pointer once it shows its resize cursor. A motion a pixel either way inside the handle asks again, as a
        // hand on a mouse does, should the frame have been laid out again under a still pointer.
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut nudge = 0;
        while !cursor_shape(session).contains("resize") {
            assert!(
                Instant::now() < deadline,
                "the handle at {press:?} never took the pointer"
            );
            nudge = 1 - nudge;
            pointer.move_to(press.0 + nudge, press.1);
            std::thread::sleep(Duration::from_millis(20));
        }
        pointer.move_to(press.0, press.1);
    }
    pointer.button(button, true);
    let steps = travel.0.abs().max(travel.1.abs()).max(1);
    for step in 1..=steps {
        let along = |total: i32, origin: u32| {
            (i64::from(origin) + i64::from(total) * i64::from(step) / i64::from(steps)) as u32
        };
        pointer.move_to(along(travel.0, press.0), along(travel.1, press.1));
        std::thread::sleep(Duration::from_millis(10));
    }
    (pointer, keys)
}

#[test]
fn foot_resized_from_each_edge_and_a_corner_snapped_and_unsnapped_has_the_size_it_drew() {
    // gnoblin-743, with the real terminal: foot draws whole cells and asks for the desktop's titlebar. Each resize holds the sides it
    // does not move and leaves the window at the size foot drew; a snap fills the left half, told its edges on the work area are
    // tiled; dragged away, it floats at its size again, told none.
    if !installed("foot") {
        eprintln!("skipping: foot is not on PATH");
        return;
    }
    let (_prefix, mut session) = start();
    let _foot = run_client(
        &session,
        None,
        "foot",
        &["-c", "/dev/null", "-a", "footcells", "-W", "60x16", "sleep", "600"],
    );
    let window = placed(&mut session, "footcells");
    // Into the middle of the screen, so every side has room.
    drag(
        &session,
        BUTTON_LEFT,
        true,
        false,
        ((window.x + 60.0) as u32, (window.y + 60.0) as u32),
        (200, 150),
    );
    let start = wait_drawn(&mut session, "footcells", "foot is moved into the middle", |rect| {
        rect.0 >= 150.0 && rect.1 >= 150.0
    });
    // The frame's handles: the left, the right and the bottom side, and the top one above the titlebar.
    let mut rect = start;
    for (side, travel) in [
        ("left", (-23, 0)),
        ("right", (23, 0)),
        ("bottom", (0, 23)),
        ("top", (0, -23)),
    ] {
        let before = rect;
        let press = match side {
            "left" => (before.0 - 3.0, before.1 + before.3 / 2.0),
            "right" => (before.0 + before.2 + 3.0, before.1 + before.3 / 2.0),
            "bottom" => (before.0 + before.2 / 2.0, before.1 + before.3 + 3.0),
            _ => (before.0 + before.2 / 2.0, before.1 - 31.0),
        };
        drag(
            &session,
            BUTTON_LEFT,
            false,
            true,
            (press.0 as u32, press.1 as u32),
            travel,
        );
        rect = wait_drawn(
            &mut session,
            "footcells",
            &format!("foot grows from its {side} side, the others held"),
            |now| {
                let (left, top, right, bottom) = (now.0, now.1, now.0 + now.2, now.1 + now.3);
                let was = (before.0, before.1, before.0 + before.2, before.1 + before.3);
                match side {
                    "left" => left < was.0 && (top, right, bottom) == (was.1, was.2, was.3),
                    "right" => right > was.2 && (left, top, bottom) == (was.0, was.1, was.3),
                    "bottom" => bottom > was.3 && (left, top, right) == (was.0, was.1, was.2),
                    _ => top < was.1 && (left, right, bottom) == (was.0, was.2, was.3),
                }
            },
        );
    }
    // Super and a right drag from the top-left quarter: the bottom-right corner stays.
    let before = rect;
    let watcher = Watcher::attach(&session.ipc());
    drag(
        &session,
        BUTTON_RIGHT,
        true,
        false,
        ((before.0 + 30.0) as u32, (before.1 + 30.0) as u32),
        (-17, -17),
    );
    std::thread::sleep(Duration::from_millis(500));
    let what = format!(
        "foot grows from its top-left corner {before:?}, the far corner held; published {:?}",
        watcher.shapes("footcells")
    );
    let floating = wait_drawn(&mut session, "footcells", &what, |now| {
        now.2 > before.2
            && now.3 > before.3
            && (now.0 + now.2, now.1 + now.3) == (before.0 + before.2, before.1 + before.3)
    });

    // Snapped to the left half by a Super+drag to the left edge: foot fills the zone under its titlebar.
    let press = ((floating.0 + floating.2 / 2.0) as u32, (floating.1 + 40.0) as u32);
    drag(&session, BUTTON_LEFT, true, false, press, (1 - press.0 as i32, 0));
    let half = (f64::from(SCREEN.0) / 2.0).floor();
    wait_drawn(&mut session, "footcells", "foot fills the left half", |now| {
        now.0 == 0.0 && now.2 == half && now.1 + now.3 == f64::from(SCREEN.1)
    });
    assert_eq!(
        listed_edges(&session, "footcells", "tiled_edges"),
        ["left", "top", "bottom"],
        "its edges on the work area are tiled"
    );

    // Dragged away by its titlebar, it floats at the size it had, told no tiled edge.
    let snapped = rect_of(&session, "footcells").expect("the window");
    drag(
        &session,
        BUTTON_LEFT,
        false,
        false,
        ((snapped.0 + 100.0) as u32, (snapped.1 - 14.0) as u32),
        (200, 40),
    );
    wait_drawn(
        &mut session,
        "footcells",
        "foot floats again at the size it had",
        |now| (now.2, now.3) == (floating.2, floating.3),
    );
    assert!(
        listed_edges(&session, "footcells", "tiled_edges").is_empty(),
        "no edge is tiled once it floats"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn xterm_resized_by_a_drag_lands_on_its_cells() {
    // gnoblin-743, with the real X11 terminal: xterm states its base size and cell in `WM_NORMAL_HINTS`.
    if !installed("xterm") {
        eprintln!("skipping: xterm is not on PATH");
        return;
    }
    let Some((_prefix, mut session, display)) = x11_session() else {
        return;
    };
    let _xterm = run_client(
        &session,
        Some(&display),
        "xterm",
        &[
            "-name",
            "xtcells",
            "-class",
            "xtcells",
            "-geometry",
            "70x20",
            "-e",
            "sleep",
            "600",
        ],
    );
    let window = placed(&mut session, "xtcells");
    let hints = snapshot(&session.ipc())
        .into_iter()
        .find(|node| node.id == window.id)
        .and_then(|node| node.props.into_iter().find(|prop| prop.key == "size_hints"))
        .map(|prop| prop.value_list)
        .unwrap_or_default();
    assert_eq!(hints.len(), 8, "xterm states its hints: {hints:?}");
    let (base, cell) = ((hints[4], hints[5]), (hints[6], hints[7]));
    assert!(cell.0 > 1.0 && cell.1 > 1.0, "xterm states a cell: {hints:?}");
    let press = (
        (window.x + window.width - 30.0) as u32,
        (window.y + window.height - 30.0) as u32,
    );
    super_right_drag(&session, press, (23, 23));
    session.wait_for("the drag leaves xterm on its cells, larger", |session| {
        rect_of(session, "xtcells").is_some_and(|rect| {
            rect.2 > window.width
                && ((rect.2 - base.0) / cell.0).fract() == 0.0
                && ((rect.3 - base.1) / cell.1).fract() == 0.0
        })
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// What one frame shows of a window's far edges: the right edge on one row and the bottom edge in one column, both measured
/// from a point inside the window near its bottom-right corner.
type Edges = (Option<i32>, Option<i32>);

/// The runs of equal values in `frames`, as `value×count`, for a failure message.
fn runs(frames: &[Edges]) -> String {
    let mut out: Vec<(Edges, usize)> = Vec::new();
    for frame in frames {
        match out.last_mut() {
            Some((held, count)) if held == frame => *count += 1,
            _ => out.push((*frame, 1)),
        }
    }
    out.iter()
        .map(|((right, bottom), count)| format!("{right:?}/{bottom:?}×{count}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// How many frames the session has presented on its screen.
fn frames_presented(session: &Gnoblin) -> f64 {
    snapshot(&session.ipc())
        .into_iter()
        .filter(|node| node.class == "screen")
        .flat_map(|node| node.props)
        .find(|prop| prop.key == "frame_presented_total")
        .map_or(0.0, |prop| prop.value_double)
}

/// Where a drag takes hold of a window to move its left or top side.
#[derive(Clone, Copy, Debug)]
enum Grip {
    /// The frame's left handle: the right edge is held.
    LeftHandle,
    /// The frame's top handle, above the titlebar: the bottom edge is held.
    TopHandle,
    /// Super and a right drag from the top-left quarter: both are held.
    SuperCorner,
}

impl Grip {
    /// Whether the drag holds the right edge, and the bottom edge.
    const fn holds(self) -> (bool, bool) {
        match self {
            Grip::LeftHandle => (true, false),
            Grip::TopHandle => (false, true),
            Grip::SuperCorner => (true, true),
        }
    }
}

/// The three drags that move the left or the top side, each far enough to cross several cells.
const GRIPS: [Grip; 3] = [Grip::LeftHandle, Grip::TopHandle, Grip::SuperCorner];

/// Runs each of [`GRIPS`] on the window of `app`, copying every frame drawn meanwhile, and checks that no frame shows a held
/// edge anywhere but where it was, and that the window grew. Every grip runs before the check fails, so a failure names each.
fn held_edges_stay_put_in_every_frame(session: &mut Gnoblin, app: &str) {
    let mut failures: Vec<String> = Vec::new();
    for grip in GRIPS {
        let (holds_right, holds_bottom) = grip.holds();
        let before = wait_drawn(session, app, &format!("{app} is still before {grip:?}"), |_| true);
        let (right, bottom) = ((before.0 + before.2) as i32, (before.1 + before.3) as i32);
        let probe = (right - 20, bottom - 20);
        let (press, travel, button, with_super, on_handle) = match grip {
            Grip::LeftHandle => (
                (before.0 - 3.0, before.1 + before.3 / 2.0),
                (-20, 0),
                BUTTON_LEFT,
                false,
                true,
            ),
            Grip::TopHandle => (
                (before.0 + before.2 / 2.0, before.1 - 31.0),
                (0, -30),
                BUTTON_LEFT,
                false,
                true,
            ),
            Grip::SuperCorner => (
                (before.0 + 30.0, before.1 + 30.0),
                (-25, -25),
                BUTTON_RIGHT,
                true,
                false,
            ),
        };
        let presented = frames_presented(session);
        let recorder = FrameRecorder::start(&session.wayland(), move |shot| {
            (shot.edge_right(probe), shot.edge_down(probe))
        });
        drag(
            session,
            button,
            with_super,
            on_handle,
            (press.0 as u32, press.1 as u32),
            travel,
        );
        let after = wait_drawn(session, app, &format!("{app} settles after {grip:?}"), |_| true);
        let frames = recorder.finish();
        let presented = frames_presented(session) - presented;
        eprintln!(
            "{app}, {grip:?}: {} frames copied of {presented} presented: {}",
            frames.len(),
            runs(&frames)
        );
        assert!(
            (holds_right && after.2 > before.2) || (holds_bottom && after.3 > before.3),
            "{app} grew by {grip:?}: {before:?} to {after:?}"
        );
        let moved: Vec<(usize, Edges)> = frames
            .iter()
            .enumerate()
            .filter(|(_, (seen_right, seen_bottom))| {
                (holds_right && *seen_right != Some(right)) || (holds_bottom && *seen_bottom != Some(bottom))
            })
            .map(|(at, edges)| (at, *edges))
            .collect();
        if !moved.is_empty() {
            failures.push(format!(
                "{app}, {grip:?}: the held edges (right {right}, bottom {bottom}) moved in {} of {} frames: {moved:?}; every \
                 frame: {}",
                moved.len(),
                frames.len(),
                runs(&frames)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Moves the window of `app` into the middle of the screen with Super and a left drag, so every side has room.
fn into_the_middle(session: &mut Gnoblin, app: &str) {
    let window = placed(session, app);
    drag(
        session,
        BUTTON_LEFT,
        true,
        false,
        ((window.x + 60.0) as u32, (window.y + 60.0) as u32),
        (250, 200),
    );
    wait_drawn(session, app, &format!("{app} is moved into the middle"), |rect| {
        rect.0 >= 150.0 && rect.1 >= 150.0
    });
}

#[test]
fn a_stepped_window_keeps_its_held_edges_in_every_frame_of_a_left_top_and_corner_drag() {
    // gnoblin-s70n: each time a terminal drew the next cell during a drag of its left or top side, the frame showed the new
    // size at the old place, so the held right or bottom edge moved by a cell for a frame before the window was moved back.
    // Every frame of the drag is copied, and the held edges are where they were in each.
    let (_prefix, mut session) = start();
    let _cells = CellClient::map(&session.wayland(), "framecells", CELL, (420, 260), 0xffff_ffff);
    into_the_middle(&mut session, "framecells");
    held_edges_stay_put_in_every_frame(&mut session, "framecells");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn foot_keeps_its_held_edges_in_every_frame_of_a_left_top_and_corner_drag() {
    // gnoblin-s70n, with the real terminal.
    if !installed("foot") {
        eprintln!("skipping: foot is not on PATH");
        return;
    }
    let (_prefix, mut session) = start();
    let _foot = run_client(
        &session,
        None,
        "foot",
        &["-c", "/dev/null", "-a", "footframes", "-W", "60x16", "sleep", "600"],
    );
    into_the_middle(&mut session, "footframes");
    held_edges_stay_put_in_every_frame(&mut session, "footframes");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Waits until the window of `app` lists `want` in its `resize_edges`; fails naming `what` and what it lists.
fn wait_resize_edges(session: &mut Gnoblin, app: &str, want: &[&str], what: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let listed = listed_edges(session, app, "resize_edges");
        if listed == want {
            return;
        }
        assert!(
            Instant::now() < deadline && session.exited().is_none(),
            "{what}: {app}'s resize_edges is {listed:?}, not {want:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn resize_edges_hold_only_while_a_resize_runs() {
    // Each resize the bundled plugins run names the edges it moves in the window's `resize_edges` while it runs, and clears it
    // however it ends: a release, a pointer that goes away before its release, Escape in the keyboard mode. A name left behind
    // would hold the window's far edge through every later write.
    let (_prefix, mut session) = start();
    let _cells = CellClient::map(&session.wayland(), "edgecells", CELL, (420, 260), 0xffff_ffff);
    into_the_middle(&mut session, "edgecells");

    // The left handle, dragged and released.
    let at = wait_drawn(&mut session, "edgecells", "edgecells is still", |_| true);
    let press = ((at.0 - 3.0) as u32, (at.1 + at.3 / 2.0) as u32);
    let (mut pointer, _keys) = press_and_move(&session, BUTTON_LEFT, false, true, press, (-20, 0));
    wait_resize_edges(&mut session, "edgecells", &["left"], "while its left handle is dragged");
    pointer.button(BUTTON_LEFT, false);
    wait_resize_edges(&mut session, "edgecells", &[], "once its left handle is let go");
    drop(pointer);

    // Super and a right drag from the top-left quarter, whose pointer goes away before the release.
    let at = wait_drawn(
        &mut session,
        "edgecells",
        "edgecells is still after the left handle",
        |_| true,
    );
    let press = ((at.0 + 30.0) as u32, (at.1 + 30.0) as u32);
    let (pointer, mut keys) = press_and_move(&session, BUTTON_RIGHT, true, false, press, (-25, -25));
    wait_resize_edges(
        &mut session,
        "edgecells",
        &["left", "top"],
        "while its top-left corner is dragged",
    );
    drop(pointer);
    keys.release_super();
    wait_resize_edges(
        &mut session,
        "edgecells",
        &[],
        "once the pointer that dragged it is gone",
    );

    // The keyboard mode moves the right and bottom edges, and Escape ends it.
    wait_focused(&mut session, "edgecells");
    keys.alt_plus(KEY_F8);
    wait_resize_edges(
        &mut session,
        "edgecells",
        &["right", "bottom"],
        "in the keyboard resize mode",
    );
    keys.tap(KEY_ESCAPE);
    wait_resize_edges(&mut session, "edgecells", &[], "once Escape ends the keyboard resize");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_second_press_of_the_dragging_button_ends_the_corner_resize_and_clears_its_edges() {
    // A second press of the dragging button with no release between ends the first drag as cancelled (the seat takes the
    // press for a lost release). The window goes back to where the drag found it, and the drag's `left` and `top` go.
    let (_prefix, mut session) = start();
    let _cells = CellClient::map(&session.wayland(), "takecells", CELL, (420, 260), 0xffff_ffff);
    into_the_middle(&mut session, "takecells");
    let found = wait_drawn(&mut session, "takecells", "takecells is still", |_| true);
    let press = ((found.0 + 30.0) as u32, (found.1 + 30.0) as u32);
    let (mut pointer, mut keys) = press_and_move(&session, BUTTON_RIGHT, true, false, press, (-25, -25));
    wait_resize_edges(
        &mut session,
        "takecells",
        &["left", "top"],
        "while its top-left corner is dragged",
    );
    pointer.button(BUTTON_RIGHT, true);
    wait_resize_edges(&mut session, "takecells", &[], "once a second press ends the drag");
    let back = wait_drawn(
        &mut session,
        "takecells",
        "takecells goes back after the second press",
        |now| now == found,
    );
    assert_eq!(back, found, "the cancelled drag puts the window back");
    pointer.button(BUTTON_RIGHT, false);
    keys.release_super();
    wait_resize_edges(&mut session, "takecells", &[], "once the button is let go");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn the_keyboard_resize_mode_ended_by_the_session_locking_clears_its_edges() {
    let (_prefix, mut session) = start();
    let _cells = CellClient::map(&session.wayland(), "lockcells", CELL, (420, 260), 0xffff_ffff);
    into_the_middle(&mut session, "lockcells");
    let mut keys = Typist::connect(&session.wayland());
    wait_focused(&mut session, "lockcells");
    keys.alt_plus(KEY_F8);
    wait_resize_edges(
        &mut session,
        "lockcells",
        &["right", "bottom"],
        "in the keyboard resize mode",
    );
    crate::support::take_lock(&session.ipc());
    wait_resize_edges(&mut session, "lockcells", &[], "once the session locks");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_window_closed_mid_drag_leaves_no_edge_named_on_the_window_that_maps_next() {
    // The drag's window goes with its node while the button is still down. The release then ends a drag of a window that
    // is gone, and the window that maps next, at the same place, is named nothing.
    if !installed("foot") {
        eprintln!("skipping: foot is not on PATH");
        return;
    }
    let (_prefix, mut session) = start();
    let foot = run_client(
        &session,
        None,
        "foot",
        &["-c", "/dev/null", "-a", "footgone", "-W", "60x16", "sleep", "600"],
    );
    into_the_middle(&mut session, "footgone");
    let at = wait_drawn(&mut session, "footgone", "foot is still", |_| true);
    let press = ((at.0 - 3.0) as u32, (at.1 + at.3 / 2.0) as u32);
    let (mut pointer, _keys) = press_and_move(&session, BUTTON_LEFT, false, true, press, (-20, 0));
    wait_resize_edges(&mut session, "footgone", &["left"], "while its left handle is dragged");
    drop(foot);
    session.wait_for("foot's window is gone", |session| {
        window_of(session, "footgone").is_none()
    });
    pointer.button(BUTTON_LEFT, false);
    let _next = CellClient::map(&session.wayland(), "nextcells", CELL, (420, 260), 0xffff_ffff);
    let next = wait_drawn(&mut session, "nextcells", "the next window is drawn", |_| true);
    assert!(
        listed_edges(&session, "nextcells", "resize_edges").is_empty(),
        "the next window is named no edge"
    );
    // A drag of the next window from its right handle grows it to the right and leaves its left side where it is: no
    // right edge is held for it.
    drag(
        &session,
        BUTTON_LEFT,
        false,
        true,
        ((next.0 + next.2 + 3.0) as u32, (next.1 + next.3 / 2.0) as u32),
        (30, 0),
    );
    let grown = wait_drawn(&mut session, "nextcells", "the next window grows to the right", |now| {
        now.2 > next.2
    });
    assert_eq!(
        grown.0, next.0,
        "its left side stays where it was: {next:?} to {grown:?}"
    );
    wait_resize_edges(&mut session, "nextcells", &[], "once its right handle is let go");
    assert!(session.exited().is_none(), "{}", session.log_text());
}
