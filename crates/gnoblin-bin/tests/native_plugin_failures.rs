//! A native plugin in the compositor process, when it fails.
//!
//! The plugin runs on a thread of the compositor process, so it can fail in ways a separate process cannot take the compositor
//! down with. What each test pins is what the session does while it has:
//!
//! 1. **A hung callback does not stall the compositor or the lock.** The plugin's thread is stuck inside a callback for good. The
//!    compositor's tree keeps answering, and the session lock, which the plugin held by renewing a lease, goes to the built-in
//!    card when the lease lapses. The time is measured from this test, on its own clock, from the moment the plugin wrote that
//!    it hung to the moment the card's line was read: it is not the plugin's own measure (the plugin cannot be asked anything).
//! 2. **A panic in a callback is contained.** The plugin's next callback runs, and the next window is placed by it.
//! 3. **A call from a retired generation does nothing.** A thread the plugin started calls the core after the plugin asked to
//!    exit and was retired; the core answers `Retired` and the session goes on.
//! 4. **A plugin that ends does not end the session.** It asks to exit with an error code: the host stops it alone, `plugin list`
//!    shows it `failed` with the code, the compositor's own window management takes the windows, and the session goes on.
//! 5. **A plugin that cannot load is the same.** The `init` that fails is logged with its reason, `plugin list` shows it `failed`,
//!    and the session runs without it.

use std::time::{Duration, Instant};

mod support;
use support::lock_session::{CARD_WITHIN, SLACK, view};
use support::native_plugin::*;
use support::{Mapper, scene, take_lock};

/// What a read of the compositor's tree may take while the plugin is stuck. It takes milliseconds when nothing is wrong; this is
/// what a machine that other tests keep busy may take, and well under the seconds a compositor that waited for the plugin would.
const SERVE_WITHIN: Duration = Duration::from_secs(2);

/// Where the fixture plugin puts the nth window it places.
fn shell_place(n: u32) -> (f64, f64) {
    (300.0 + 20.0 * f64::from(n), 200.0)
}

fn placed_by_the_plugin(window: &support::Window, n: u32) -> bool {
    let (x, y) = shell_place(n);
    (window.x - x).abs() < 0.5 && (window.y - y).abs() < 0.5
}

fn started(start: Start, prepared: &[(&str, &str)]) -> Gnoblin {
    let mut session = Gnoblin::start(start, &plugins().fault, &[], prepared);
    session.wait_plugin_runs();
    session.wait_noted("started");
    session
}

#[test]
fn a_hung_callback_lets_the_lock_lease_lapse_and_the_card_takes_over_within_the_bound() {
    let mut session = started(Start::Compositor, &[]);
    let ipc = session.ipc();

    // The plugin holds the lock screen: it engages on the lock and renews its lease, as the stock screen does.
    take_lock(&ipc);
    session.wait_for("the plugin holds the lock screen", |_| {
        let seen = view(&ipc);
        seen.state == "locked" && seen.engaged
    });
    std::thread::sleep(Duration::from_millis(900));
    assert!(
        session
            .find(|line| line.contains("the built-in lock card is up"))
            .is_none(),
        "the card is up while the plugin holds the screen:\n{}",
        session.log_text()
    );

    // The callback never returns. `since` is read after the plugin wrote that it hung, so it is never earlier than the hang.
    session.command("hang", "");
    session.wait_noted("hanging");
    let since = Instant::now();

    // The compositor does not wait for the plugin: its tree answers a new connection, and a client maps a window, while the
    // plugin's thread is inside the callback.
    let answered = Instant::now();
    let windows = scene(&ipc);
    assert!(
        answered.elapsed() < SERVE_WITHIN,
        "the tree took {:?} to answer",
        answered.elapsed()
    );
    assert!(windows.is_empty(), "{windows:?}");
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("during", "During the hang");
    session.wait_for(
        "the compositor shows the window the hung plugin cannot place",
        |session| scene(&session.ipc()).iter().any(|window| window.app_id == "during"),
    );

    // The lease lapses two seconds after the last beat (the plugin beat at most 400 ms before it hung) and the card follows a second
    // after the lapse: between the two seconds, and the bound with the slack a loaded machine needs.
    let card = session.wait_log("the built-in card takes the lock", |line| {
        // The compositor's wording of who holds it is the `words` lane's; the card coming up is what is pinned.
        line.contains("holds the lock screen: the built-in lock card is up")
    });
    let took = card.at.duration_since(since);
    assert!(
        took >= Duration::from_secs(2),
        "the card took over {took:?} after the hang, before the lease could have lapsed"
    );
    assert!(
        took <= CARD_WITHIN + SLACK,
        "the card took {took:?} after the hang, past the bound of {:?}",
        CARD_WITHIN + SLACK
    );
    assert_eq!(
        view(&ipc).state,
        "locked",
        "the session stays locked while the plugin hangs"
    );
    // The budget saw it too: a callback that never returns is a strike the moment it passes two seconds, while it still runs.
    session.wait_log("the budget counts the hung callback", |line| {
        line.contains("timer_add of generation")
            && line.contains("ran past its")
            && line.contains("strike 1 within 30 s")
    });
    assert!(
        session.exited().is_none(),
        "the compositor runs on:\n{}",
        session.log_text()
    );
}

#[test]
fn a_panic_in_a_callback_is_contained_and_the_next_event_is_delivered() {
    let mut session = started(Start::Compositor, &[]);
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("before", "Before");
    wait_for_window(
        &mut session,
        "the plugin places the window before the panic",
        "before",
        |window| placed_by_the_plugin(window, 0),
    );
    let before: u64 = session.noted("ticks").and_then(|ticks| ticks.parse().ok()).unwrap_or(0);

    session.command("panic", "");
    session.wait_noted("panicking");
    session.wait_log("the core records the contained panic", |line| {
        line.contains("panicked; contained, the next event is still delivered")
    });

    // The timer that panicked fires again, and the plugin still places a window that opens afterwards.
    session.wait_for("the plugin's timer still runs after the panic", |session| {
        session
            .noted("ticks")
            .and_then(|ticks| ticks.parse::<u64>().ok())
            .is_some_and(|ticks| ticks > before + 3)
    });
    mapper.map_window("after", "After");
    wait_for_window(
        &mut session,
        "the plugin still places windows after the panic",
        "after",
        |window| placed_by_the_plugin(window, 1),
    );
    assert!(
        session.exited().is_none(),
        "the compositor runs on:\n{}",
        session.log_text()
    );
}

#[test]
fn a_call_from_a_generation_that_retired_is_refused_and_the_session_goes_on() {
    let mut session = started(Start::Compositor, &[]);
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("before", "Before");
    wait_for_window(&mut session, "the plugin places the window", "before", |window| {
        placed_by_the_plugin(window, 0)
    });

    // The plugin asks to exit cleanly, which retires its generation. A thread it started waits for that and then calls the core.
    session.command("exit", "0");
    let late = session.wait_noted("late-call");
    assert!(
        late.contains("Retired"),
        "the late call was answered with `{late}`, not Retired"
    );
    session.wait_log("the generation was retired", |line| line.contains("retired generation"));
    let row = wait_plugin_state(&mut session, "fixture_plugin_fault", "stopped");
    assert_eq!(row["error"], "", "a clean exit is no error: {row}");

    // The core did not take the call, and the compositor serves: the plugin is gone from the tree, so the compositor's own window
    // management places the next window, and it is not where the plugin would have put it.
    mapper.map_window("after", "After");
    wait_for_window(
        &mut session,
        "the compositor places the window the plugin no longer sees",
        "after",
        |window| !placed_by_the_plugin(window, 1) && !placed_by_the_plugin(window, 0),
    );
    assert!(
        session.exited().is_none(),
        "the compositor runs on:\n{}",
        session.log_text()
    );
}

#[test]
fn a_plugin_that_ends_does_not_end_the_session_and_the_guardian_is_told() {
    let mut session = started(Start::Guardian, &[]);
    session.wait_log("the session is ready", |line| line.contains("[guardian] session ready"));
    session.wait_log("the plugin accepted its configuration", |line| {
        line.contains("[guardian] configuration revision 0 accepted")
    });
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("before", "Before");
    wait_for_window(&mut session, "the plugin places the window", "before", |window| {
        placed_by_the_plugin(window, 0)
    });

    // The plugin fails: it asks to exit with a code that is an error. The host stops it, and only it.
    session.command("exit", "3");
    session.wait_log("the host logs the plugin's end", |line| {
        line.contains("the plugin fixture_plugin_fault asked to exit with code 3 and stopped; the others run")
    });
    let row = wait_plugin_state(&mut session, "fixture_plugin_fault", "failed");
    assert_eq!(row["error"], "the plugin asked to exit with code 3", "{row}");
    assert_eq!(row["generation"], 0, "{row}");

    // The session is still up: the compositor was not restarted and nothing ended the session, and it places the next window.
    mapper.map_window("after", "After");
    wait_for_window(&mut session, "the compositor places the window", "after", |window| {
        !placed_by_the_plugin(window, 1) && !placed_by_the_plugin(window, 0)
    });
    let log = session.log_text();
    assert_eq!(
        log.matches("started compositor (").count(),
        1,
        "the compositor was restarted:\n{log}"
    );
    assert!(!log.contains("session ended"), "the session ended:\n{log}");
    assert!(
        !log.contains("[guardian] compositor exited"),
        "the compositor exited:\n{log}"
    );
    assert!(session.exited().is_none(), "the guardian runs on:\n{log}");
}

#[test]
fn a_plugin_that_cannot_load_is_logged_with_its_reason_and_the_session_runs_without_it() {
    let mut session = Gnoblin::start(Start::Guardian, &plugins().fault, &[], &[("fail-init", "")]);
    session.wait_log("the session is ready", |line| line.contains("[guardian] session ready"));
    let failed = session.wait_log("the plugin's init failure is logged with its reason", |line| {
        line.contains("the plugin fixture_plugin_fault did not start, the others run: ")
    });
    assert!(
        failed.text.contains("the fixture was told to fail its init"),
        "{}",
        failed.text
    );
    let row = wait_plugin_state(&mut session, "fixture_plugin_fault", "failed");
    assert!(
        row["error"]
            .as_str()
            .is_some_and(|error| error.contains("the fixture was told to fail its init")),
        "{row}"
    );
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("window", "Window");
    wait_for_window(&mut session, "the compositor places the window", "window", |window| {
        !placed_by_the_plugin(window, 0)
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn callbacks_past_the_two_second_budget_strike_and_three_in_thirty_seconds_degrade_the_plugin() {
    let mut session = started(Start::Compositor, &[]);
    // The generation that runs before the strikes: generation numbers are the process's (the std host's own context is 1), so
    // the plugin's first generation is read and not assumed.
    let before = wait_plugin_state(&mut session, "fixture_plugin_fault", "running")["generation"].clone();
    // A callback that returns after 2.4 s: logged once, a strike while it still runs, and the plugin goes on afterwards.
    session.command("slow", "2400");
    let first = session.wait_log("the first strike is logged", |line| {
        line.contains("timer_add of generation") && line.contains("strike 1 within 30 s")
    });
    assert!(first.text.contains("budget"), "{}", first.text);
    session.wait_log("the late callback is noted when it returns", |line| {
        line.contains("returned after")
    });
    assert!(
        !session.log_text().contains("DEGRADED"),
        "one strike does not degrade:\n{}",
        session.log_text()
    );

    session.command("slow", "2400");
    session.wait_log("the second strike", |line| line.contains("strike 2 within 30 s"));
    session.wait_log("the second late callback returned", |line| {
        line.contains("returned after") && line.contains("generation")
    });
    session.command("slow", "2400");
    session.wait_log("the third strike latches the degraded state", |line| {
        line.contains("strike 3 within 30 s") && line.contains("DEGRADED")
    });

    // Degraded, the plugin's generation retires once the third slow callback returns, and after a back-off of 1 s the plugin loads
    // again by itself, in a new generation with no strikes. The compositor runs on.
    session.wait_log("the host retires the degraded plugin", |line| {
        line.contains("the plugin fixture_plugin_fault is degraded and its generation retired")
            && line.contains("restarts in 1 s")
    });
    session.wait_log("the restart is logged", |line| {
        line.contains("the plugin fixture_plugin_fault loads again: its back-off has passed")
    });
    let again = wait_plugin_state(&mut session, "fixture_plugin_fault", "running");
    assert!(
        again["generation"].as_u64() > before.as_u64(),
        "a new generation: {before} then {again}"
    );
    assert!(
        session.exited().is_none(),
        "the compositor runs on:\n{}",
        session.log_text()
    );
}
