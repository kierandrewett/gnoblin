//! The figures the IPC's `plugin_host` and `seat` objects publish, read from a real session with `gnoblinctl`.
//!
//! 1. **A callback that sleeps is the longest turn:** the fault fixture sleeps 900 ms in a timer callback. While it sleeps and for
//!    a second after it returns, `plugin_host` names the fixture and a turn of at least that long, and once the second has passed
//!    the figure falls back to what the plugins' short turns take.
//! 2. **The pointer is read back:** a virtual pointer moves over a client's window, and `seat` names the output, the position
//!    on it, the window as the surface and the client's application id as its owner; moved off the window, it says nothing is there.

use std::time::{Duration, Instant};

mod support;
use support::Mapper;
use support::native_plugin::*;

/// How long the fixture's callback sleeps.
const SLEPT: Duration = Duration::from_millis(900);

/// The value of `property` of the one object of type `object`, as `gnoblinctl OBJECT get ID PROPERTY` prints it.
#[track_caller]
fn figure(session: &Gnoblin, object: &str, property: &str) -> String {
    let (code, listed, err) = ctl(session, &[object, "list"]);
    assert_eq!((code, err.as_str()), (0, ""), "{object} list: {listed}");
    let id = listed
        .lines()
        .find_map(|line| {
            line.split_whitespace()
                .next()
                .filter(|id| id.chars().all(|c| c.is_ascii_digit()))
        })
        .unwrap_or_else(|| panic!("`gnoblinctl {object} list` lists no object:\n{listed}"));
    let (code, value, err) = ctl(session, &[object, "get", id, property]);
    assert_eq!((code, err.as_str()), (0, ""), "{object} get {id} {property}: {value}");
    // Text prints with its quotes; a number or a list prints bare.
    value.trim().trim_matches('"').to_owned()
}

fn milliseconds(session: &Gnoblin) -> f64 {
    figure(session, "plugin_host", "turn_max_ms")
        .parse()
        .expect("turn_max_ms prints a number")
}

#[test]
fn a_callback_that_sleeps_is_the_longest_turn_of_the_plugin_thread_and_its_plugin_is_named() {
    let mut session = Gnoblin::start(Start::Compositor, &plugins().fault, &[], &[]);
    session.wait_plugin_runs();
    session.wait_noted("started");

    session.command("slow", &SLEPT.as_millis().to_string());
    session.wait_noted("slowing");
    let deadline = Instant::now() + PATIENCE;
    loop {
        // The figure counts a turn that is still running, so it climbs while the fixture sleeps and holds after it returns.
        let longest = milliseconds(&session);
        if longest >= SLEPT.as_millis() as f64 {
            assert!(
                longest < (SLEPT * 4).as_millis() as f64,
                "the turn took what the fixture slept, not far more: {longest} ms"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "plugin_host never showed the sleeping turn; last {longest} ms\n{}",
            session.log_text()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        figure(&session, "plugin_host", "turn_max_plugin"),
        "fixture_plugin_fault",
        "the plugin that slept is the one named"
    );
    let strikes = figure(&session, "plugin_host", "strikes");
    assert!(
        strikes.contains("fixture_plugin_fault:0"),
        "a turn inside its two seconds is no strike: {strikes}"
    );

    // A second after the turn the figure is the plugins' short turns again, and an idle thread says 0.
    session.wait_noted("slowed");
    session.wait_for("the sleeping turn to leave the last second", |session| {
        milliseconds(session) < 500.0
    });
}

#[test]
fn the_pointer_over_a_client_window_reads_back_as_its_position_its_surface_and_its_owner() {
    // The minimal plugin places and shows the client's window, as a plugin that manages windows does.
    let launch = Launch::compositor(&[])
        .with_plugin(&plugins().fault)
        .with_plugin(&plugins().minimal);
    let mut session = Gnoblin::launch(Home::new(), launch);
    session.wait_plugin_runs();
    session.wait_noted("started");
    let mut mapper = Mapper::connect(&session.wayland());
    // The session gives no pointer focus to a client that has no `wl_pointer`, so the window's client binds one as an application does.
    mapper.listen_pointer();
    mapper.map_window_sized("org.example.figures", "Figures", 400, 300);
    let (width, height) = screen_size(&session.ipc());
    let mut pointer = Pointer::connect(&session.wayland(), (width as u32, height as u32));

    // The window is placed after it is mapped, so each turn aims at where it is now, as a hand follows a window that moves.
    let deadline = Instant::now() + PATIENCE;
    let mut turn = 0u32;
    let (x, y) = loop {
        turn += 1;
        // The client reads its events as an application does, so it answers the configures the session sends it.
        mapper.roundtrip();
        let window = wait_for_window(&mut session, "the window is placed", "org.example.figures", |window| {
            window.width >= 400.0 && window.height >= 300.0
        });
        let (x, y) = (
            (window.x + window.width / 2.0).trunc(),
            (window.y + window.height / 2.0).trunc(),
        );
        // Each turn moves the pointer a pixel the other way too, since a move to where it already is changes nothing.
        pointer.move_to(x as u32 + turn % 2, y as u32);
        let surface = figure(&session, "seat", "pointer_surface");
        if surface == "window" {
            break (x, y);
        }
        assert!(
            Instant::now() < deadline,
            "seat never named the window under the pointer at ({x}, {y}); it says {surface:?} at {} {}\nthe window: {window:?}\n{}",
            figure(&session, "seat", "pointer_x"),
            figure(&session, "seat", "pointer_y"),
            session.log_text()
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    pointer.move_to(x as u32, y as u32);
    session.wait_for("seat to read the position the pointer ended at", |session| {
        figure(session, "seat", "pointer_x")
            .parse::<f64>()
            .is_ok_and(|read| read == x)
    });
    assert_eq!(figure(&session, "seat", "pointer_owner_kind"), "client");
    assert_eq!(figure(&session, "seat", "pointer_owner"), "org.example.figures");
    assert!(
        !figure(&session, "seat", "pointer_output").is_empty(),
        "the output is named"
    );
    assert_eq!(
        figure(&session, "seat", "pointer_x").parse::<f64>().expect("a number"),
        x
    );
    assert_eq!(
        figure(&session, "seat", "pointer_y").parse::<f64>().expect("a number"),
        y
    );

    // Off the window, and on the output's far corner, nothing is under the pointer.
    pointer.move_to(width as u32 - 3, height as u32 - 3);
    session.wait_for("seat to say nothing is under the pointer", |session| {
        figure(session, "seat", "pointer_surface") == "none"
    });
    assert_eq!(figure(&session, "seat", "pointer_owner_kind"), "none");
}
