//! Wayland clients under the bundled plugins, as a user runs the session: `gnoblin` installed in a prefix with the bundled
//! plugins beside its core, started as the guardian with no plugin named. What a window is told before it maps, and what
//! the compositor keeps of a client that has left.
//!
//! These run where the in-process tests of `gnoblin-wayland` cannot reach: there the stock window manager places each
//! window before its first configure, here a plugin places it from its node afterwards.

use std::os::unix::fs::MetadataExt as _;
use std::time::Duration;

use crate::screen_of;
use crate::support::native_plugin::{Gnoblin, Home, Launch, Prefix};
use crate::support::{Mapper, scene};

/// A session of the bundled plugins with every one of them running. The prefix holds the binary and the plugins, so it
/// lives as long as the session.
fn bundled_session() -> (Prefix, Gnoblin) {
    let prefix = Prefix::new();
    prefix.install_bundled();
    let mut session = Gnoblin::launch(Home::new(), Launch::guardian(&[]).with_binary(prefix.binary()));
    session.wait_serving();
    session.wait_log("the last bundled plugin runs", |line| {
        line.contains("the plugin media-keys runs from ")
    });
    (prefix, session)
}

/// Whether the compositor holds a window of `app`.
fn has_window(session: &Gnoblin, app: &str) -> bool {
    scene(&session.ipc()).iter().any(|window| window.app_id == app)
}

/// The process id of the compositor the guardian started, from the line the guardian logs.
fn compositor_pid(session: &mut Gnoblin) -> u32 {
    let started = session.wait_log("the compositor starts", |line| {
        line.contains("[guardian] started compositor (")
    });
    started
        .text
        .rsplit_once("pid ")
        .and_then(|(_, rest)| rest.split(')').next())
        .and_then(|number| number.parse().ok())
        .unwrap_or_else(|| panic!("no pid in {:?}", started.text))
}

/// How many descriptors of process `pid` are open on the file `file` (device, inode).
fn descriptors_on(pid: u32, file: (u64, u64)) -> usize {
    std::fs::read_dir(format!("/proc/{pid}/fd")).map_or(0, |entries| {
        entries
            .filter_map(Result::ok)
            .filter(|entry| std::fs::metadata(entry.path()).is_ok_and(|meta| (meta.dev(), meta.ino()) == file))
            .count()
    })
}

/// A new window's first configure carries the work area of its output as bounds, so a client that restores a saved size
/// keeps it inside the output. Under the plugins it carried 0 by 0, as the plugin places the window only after it: GTK 4
/// then restored gnome-text-editor at 1714 by 1304 on a 1278 by 706 output.
#[test]
fn a_new_windows_first_configure_bounds_it_to_the_work_area() {
    let (_prefix, session) = bundled_session();
    let (width, height) = screen_of(&session);
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.open_window_without_buffer("bounded", "bounded");
    let bounds = mapper.bounds(0);
    assert!(
        bounds.is_some_and(|(bound_width, bound_height)| {
            bound_width > 0 && bound_height > 0 && f64::from(bound_width) <= width && f64::from(bound_height) <= height
        }),
        "the first configure carried the bounds {bounds:?} on a {width} by {height} screen"
    );
}

/// A window is entered on its output when it maps and not before: GTK 3 sizes a window that has had no configure yet
/// afresh at each enter and loses its frame's margins doing so, so Firefox's first window, entered before its first
/// configure, opened at its 500 by 200 minimum instead of the 1148 by 1040 it asked for.
#[test]
fn a_window_is_entered_on_its_output_when_it_maps_and_not_before() {
    let (_prefix, mut session) = bundled_session();
    let mut mapper = Mapper::connect(&session.wayland()).listening_to_outputs();
    mapper.open_window_without_buffer("entered", "entered");
    // The plugin places the window from its node, in a frame of its own: an enter that caused would have arrived.
    std::thread::sleep(Duration::from_millis(500));
    mapper.roundtrip();
    assert_eq!(
        mapper.entered(0),
        0,
        "a window with no buffer yet was told it is on an output"
    );

    mapper.draw_configured(0, (300, 200));
    session.wait_for("the window is entered on its output as it maps", |_| {
        mapper.roundtrip();
        mapper.entered(0) >= 1
    });
}

/// A client that leaves with its `xdg_dialog_v1` object alive, as every GTK 4 window's process does when it ends, leaves
/// nothing open in the compositor. Smithay's dialog object held its toplevel while the toplevel held it, so the surface
/// and every buffer its state named stayed: gnoblin-guhi, one `memfd:gdk-wayland` icon pool per GTK 4 window. The icon
/// is the buffer the compositor keeps for as long as the surface lives (the window's own shared-memory buffer it lets
/// go once it has drawn it).
#[test]
fn a_gone_dialogs_window_leaves_no_pool_open() {
    let (_prefix, mut session) = bundled_session();
    let compositor = compositor_pid(&mut session);
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.open_window_without_buffer("leaving", "leaving");
    mapper.dialog(0);
    let icon = mapper.icon(0);
    mapper.draw_configured(0, (200, 150));
    session.wait_for("the window is in the tree", |session| has_window(session, "leaving"));
    assert_eq!(
        descriptors_on(compositor, icon),
        1,
        "while the client is connected the compositor holds its icon's pool"
    );

    drop(mapper);
    session.wait_for("the window is gone", |session| !has_window(session, "leaving"));
    session.wait_for("the compositor has closed the gone client's icon pool", |_| {
        descriptors_on(compositor, icon) == 0
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// A window that closes is told to the plugins that hold its workspace. The library names the window in each of those signals by the
/// core's `Client`, which the core hands out only while the window is open, so a plugin that first held an object that tells of windows
/// after the window opened was not told: the library logged that it dropped the signal. The window-rules plugin reads the workspace of
/// each window that opens, and is such a plugin.
#[test]
fn a_closed_windows_workspace_signals_are_not_dropped() {
    let (_prefix, mut session) = bundled_session();
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.open_window_without_buffer("leaving", "leaving");
    mapper.draw_configured(0, (200, 150));
    session.wait_for("the window is in the tree", |session| has_window(session, "leaving"));
    drop(mapper);
    session.wait_for("the window is gone", |session| !has_window(session, "leaving"));
    // Another window opens and closes after it: the library's turn for the first close has run by then.
    let mut second = Mapper::connect(&session.wayland());
    second.open_window_without_buffer("after", "after");
    second.draw_configured(0, (200, 150));
    session.wait_for("the second window is in the tree", |session| {
        has_window(session, "after")
    });
    drop(second);
    session.wait_for("the second window is gone", |session| !has_window(session, "after"));
    let log = session.log_text();
    assert!(
        !log.contains("was not told"),
        "the library dropped a signal that names a closed window:\n{log}"
    );
}
