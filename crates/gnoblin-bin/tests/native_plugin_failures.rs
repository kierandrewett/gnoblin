//! A native plugin in the compositor process, when it fails.
//!
//! The plugin runs on a thread of the compositor process, so it can fail in ways a separate process cannot take the compositor
//! down with. What each test pins is what the session does while it has:
//!
//! 1. **A hung callback does not stall the compositor or open the lock.** The plugin's thread is stuck inside a callback for good,
//!    holding the lock screen. The compositor's tree keeps answering and a window that opens is shown, and the session stays
//!    locked behind its cover: the compositor draws no lock screen of its own, so a hung screen leaves nothing to type into and
//!    nothing that unlocks. Editing the plugin's block in `config.kdl` does not bring it back either: the plugin host's thread is
//!    the one that is stuck, and it is the thread that would load it again.
//! 2. **A panic in a callback is contained.** The plugin's next callback runs, and the next window is placed by it.
//! 3. **A call from a retired generation does nothing.** A thread the plugin started calls the core after the plugin asked to
//!    exit and was retired; the core answers `Retired` and the session goes on.
//! 4. **A plugin that ends does not end the session.** It asks to exit with an error code: the host stops it alone, `plugin list`
//!    shows it `failed` with the code, the compositor's own window management takes the windows, and the session goes on.
//! 5. **A plugin that cannot load is the same.** The `init` that fails is logged with its reason, `plugin list` shows it `failed`,
//!    and the session runs without it. A plugin whose start spent the plugin host's tree link (here: its attach was refused while
//!    another connection held the tree) leaves the plugins that start after it a fresh link: the next one attaches and places windows.
//! 6. **The lock screen's failures never open the lock.** With the fixture holding the lock screen and the session locked:
//!    - a panic in one of its callbacks is contained; the screen stays up and its password check still answers;
//!    - callbacks past the budget degrade it; its generation retires (its screen goes) and it loads again after the back-off and
//!      puts its screen up again, whose password check answers;
//!    - a lock screen that cannot load leaves the blank cover; editing its block in `config.kdl` (from another virtual terminal or
//!      over SSH) loads it again and its screen comes up.
//!
//!    In every case the session stays locked meanwhile and nothing typed reaches a window. The shipped binary checks passwords
//!    with PAM, so no right password can be typed here: what is asserted is that the screen's check reaches the compositor and is
//!    answered while the session stays locked. That an accepted check unlocks is `tests/lock_cover.rs` and
//!    `gnoblin-compositor`'s `tests/lock_screen.rs`, which script the password check.
//! 7. **A slow callback costs its own plugin, not the others:** example 21 runs beside the fixture, and a window's title changes
//!    all along, so the compositor always has something waiting for the plugin host. A callback that returns after six seconds
//!    (past the five a socket client may leave its link unread) is a strike against the fixture; the example, which waited for it,
//!    runs on and still reads the tree, and the compositor never lets go of the host.
//! 8. **A callback that never returns holds the plugins for thirty seconds:** meanwhile the compositor answers at once and the host
//!    keeps the tree, with the lock screen it drew; then the compositor lets go of it: the screen's node is reaped, the session
//!    stays locked behind its cover, and another connection may hold the tree.
//! 9. **The plugins start again when the host comes back:** when a callback returns after the compositor let go of the host, the
//!    host stops every plugin and starts them all again over a fresh link, and both the fixture and the example serve again.

use std::fs;
use std::time::{Duration, Instant};

mod support;
use support::lock_session::{LockView, view};
use support::native_plugin::*;
use support::{KeyLog, Mapper, scene, take_lock};

/// What a read of the compositor's tree may take while the plugin is stuck. It takes milliseconds when nothing is wrong; this is
/// what a machine that other tests keep busy may take, and well under the seconds a compositor that waited for the plugin would.
const SERVE_WITHIN: Duration = Duration::from_secs(2);

/// How long the test watches a locked session whose lock screen hangs: past the two seconds of the lease and the second of grace
/// after which the compositor's own lock card used to take the password, with room for a loaded machine.
const HELD_LOCKED: Duration = Duration::from_secs(6);

/// How long a test types at a locked session to see that nothing reaches a window.
const TYPED_FOR: Duration = Duration::from_secs(2);

/// How long the compositor lets what it sent the plugin host wait untaken before it lets go of the host: `HOST_STALL_LIMIT` in
/// `gnoblin-core-impl`'s `native_plugin.rs`.
const HOST_STALL_LIMIT: Duration = Duration::from_secs(30);

/// Whether a line of the log is the compositor letting go of the plugin host.
fn let_go(line: &str) -> bool {
    line.contains("so the compositor lets go of it")
}

/// The fault fixture, with example 21 loaded after it. The example logs each terminal window that opens (`model: a terminal joined:
/// TITLE`), so a test can tell that a plugin other than the fixture runs and reads the tree.
fn started_with_a_neighbour() -> Gnoblin {
    let launch = Launch::compositor(&[])
        .with_plugin(&plugins().fault)
        .with_plugin(&plugins().model);
    let mut session = Gnoblin::launch(Home::new(), launch);
    session.wait_plugin_runs();
    session.wait_noted("started");
    session.wait_log("the example runs", |line| line.contains("model: running"));
    session
}

/// Changes the title of the client's first window every 100 ms until `done` holds: each title is published to the plugin host, so
/// the compositor has something waiting for it all along.
#[track_caller]
fn keep_talking_until(
    session: &mut Gnoblin,
    mapper: &mut Mapper,
    what: &str,
    patience: Duration,
    mut done: impl FnMut(&Gnoblin) -> bool,
) {
    let deadline = Instant::now() + patience;
    let mut said = 0u32;
    while !done(session) {
        assert!(
            session.exited().is_none(),
            "gnoblin ended before: {what}\n{}",
            session.log_text()
        );
        assert!(
            Instant::now() < deadline,
            "never reached: {what}\n{}",
            session.log_text()
        );
        said += 1;
        mapper.set_title(0, &format!("Chatty {said}"));
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// How many times the fixture's timer has run, as it last wrote.
fn ticks(session: &Gnoblin) -> u64 {
    session.noted("ticks").and_then(|ticks| ticks.parse().ok()).unwrap_or(0)
}

/// Where the fixture plugin puts the nth window it places.
fn plugin_place(n: u32) -> (f64, f64) {
    (300.0 + 20.0 * f64::from(n), 200.0)
}

fn placed_by_the_plugin(window: &support::Window, n: u32) -> bool {
    let (x, y) = plugin_place(n);
    (window.x - x).abs() < 0.5 && (window.y - y).abs() < 0.5
}

fn started(start: Start, prepared: &[(&str, &str)]) -> Gnoblin {
    let mut session = Gnoblin::start(start, &plugins().fault, &[], prepared);
    session.wait_plugin_runs();
    session.wait_noted("started");
    session
}

/// A client with a mapped window that has the keyboard: a key the typist taps reaches it.
#[track_caller]
fn window_with_the_keyboard(session: &Gnoblin, typist: &mut Typist) -> (Mapper, KeyLog) {
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("org.example.app", "App");
    let keys = mapper.keyboard();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        typist.tap(KEY_A);
        let mut waited = Duration::ZERO;
        while waited < Duration::from_millis(500) && !keys.pressed().contains(&KEY_A) {
            mapper.roundtrip();
            std::thread::sleep(Duration::from_millis(20));
            waited += Duration::from_millis(20);
        }
        if keys.pressed().contains(&KEY_A) {
            return (mapper, keys);
        }
        assert!(
            Instant::now() < deadline,
            "the window never heard a key typed before the lock"
        );
    }
}

/// Types at the locked session for [`TYPED_FOR`] and asserts that it stays locked and that the window hears none of it.
#[track_caller]
fn typing_at_the_lock_reaches_nothing(session: &Gnoblin, typist: &mut Typist, mapper: &mut Mapper, keys: &KeyLog) {
    let ipc = session.ipc();
    let heard_before = keys.pressed().len();
    let until = Instant::now() + TYPED_FOR;
    while Instant::now() < until {
        typist.tap(KEY_B);
        std::thread::sleep(Duration::from_millis(200));
        mapper.roundtrip();
        let seen = view(&ipc);
        assert_eq!(seen.state, "locked", "the session unlocked: {seen:?}");
    }
    mapper.roundtrip();
    assert_eq!(
        keys.pressed().len(),
        heard_before,
        "the window heard what was typed at the locked session: {:?}",
        keys.pressed()
    );
}

/// Edits the fixture's block in `config.kdl` the way an editor saves it: the block now also has a setting of the plugin's own, which
/// is an edit of the block like any other.
fn edit_the_block(session: &Gnoblin) {
    let config = session.home().config().join("config.kdl");
    let text = fs::read_to_string(&config).expect("config.kdl");
    let fault = &plugins().fault;
    let name = plugin_name(fault);
    let before = plugin_block(&name, fault);
    assert!(text.contains(&before), "config.kdl has the fixture's block: {text}");
    let after = before.replacen('\n', "\n    edited true\n", 1);
    save_over(&config, &text.replace(&before, &after));
}

/// Waits until the session is locked and the plugin's screen is up under the lock node, engaged.
fn the_screen_is_up(session: &Gnoblin, what: &str, also: impl Fn(&LockView) -> bool) -> LockView {
    let ipc = session.ipc();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let seen = view(&ipc);
        if seen.state == "locked" && seen.engaged && !seen.screen.is_empty() && also(&seen) {
            return seen;
        }
        assert!(
            Instant::now() < deadline,
            "never reached: {what}; the lock is {seen:?}\n{}",
            session.log_text()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Sends a wrong password through the plugin's lock screen and returns the compositor's answer (`TOKEN RESULT ERROR`). The
/// answer says the screen's check reached the compositor and came back; the session stays locked.
#[track_caller]
fn the_screen_checks_a_password(session: &mut Gnoblin) -> String {
    for old in ["authenticating", "answered"] {
        let _ = fs::remove_file(session.fixture().join(old));
    }
    session.command("authenticate", "not the password");
    let token = session.wait_noted("authenticating");
    assert!(
        token.parse::<u64>().is_ok(),
        "the lock refused the screen's check: {token}"
    );
    let answer = session.wait_noted("answered");
    assert!(
        answer.starts_with(&format!("{token} ")),
        "the answer {answer:?} is not the one to check {token}"
    );
    let seen = view(&session.ipc());
    assert_eq!(
        seen.state, "locked",
        "a wrong password unlocked the session ({answer}): {seen:?}"
    );
    answer
}

#[test]
fn a_hung_callback_neither_stalls_the_compositor_nor_opens_the_lock() {
    let mut session = started(Start::Compositor, &[]);
    let ipc = session.ipc();

    // The plugin holds the lock screen: it engages on the lock, as the stock screen does.
    take_lock(&ipc);
    session.wait_for("the plugin holds the lock screen", |_| {
        let seen = view(&ipc);
        seen.state == "locked" && seen.engaged
    });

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

    // Nothing takes the lock screen over: the compositor draws none of its own, so the session stays locked behind its cover
    // while the plugin hangs, past the time the old built-in card waited.
    while since.elapsed() < HELD_LOCKED {
        assert_eq!(
            view(&ipc).state,
            "locked",
            "the session stays locked while the plugin hangs"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    // The budget saw it too: a callback that never returns is a strike the moment it passes two seconds, while it still runs.
    session.wait_log("the budget counts the hung callback", |line| {
        line.contains("timer_add of generation")
            && line.contains("ran past its")
            && line.contains("strike 1 within 30 s")
    });

    // Editing the plugin's block, as a user would from another virtual terminal or over SSH, does not bring the screen back:
    // the plugin host's thread is the one inside the callback, and it is the thread that would load the plugin again. The
    // session stays locked, and the only way out left is to end the session.
    let ticks = session.noted("ticks");
    edit_the_block(&session);
    let edited = Instant::now();
    while edited.elapsed() < Duration::from_secs(3) {
        assert_eq!(view(&ipc).state, "locked", "the session stays locked after the edit");
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(
        session.noted("ticks"),
        ticks,
        "the hung plugin ran again after its block was edited"
    );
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
fn a_plugin_whose_start_spent_the_tree_link_leaves_the_plugin_after_it_a_fresh_one() {
    let home = Home::new();
    let config = home.write("config/gnoblin/config.kdl", "// no plugin yet\n");
    let mut session = Gnoblin::launch(home, Launch::compositor(&[]));
    session.wait_serving();
    let ipc = session.ipc();
    // Another connection holds the tree, so the fixture's attach is refused: its start fails, and so does the link the compositor
    // gave the plugin host.
    let hold = support::TreeHold::take(&ipc);
    let fault = &plugins().fault;
    let fault_block = plugin_block(&plugin_name(fault), fault);
    save_over(&config, &fault_block);
    let refused = session.wait_log("the fixture's start fails", |line| {
        line.contains("the plugin fixture_plugin_fault did not start, the others run: ")
    });
    assert!(refused.text.contains("plugin-already-attached"), "{}", refused.text);
    hold.release(&ipc);

    // The next plugin attaches over a fresh link: it runs, and places the windows.
    let minimal = &plugins().minimal;
    let name = plugin_name(minimal);
    save_over(&config, &format!("{fault_block}{}", plugin_block(&name, minimal)));
    let (runs, failed) = (
        format!("the plugin {name} runs from "),
        format!("the plugin {name} did not start"),
    );
    session.wait_for("the next plugin starts or fails", |session| {
        session
            .find(|line| line.contains(&runs) || line.contains(&failed))
            .is_some()
    });
    assert!(
        session.find(|line| line.contains(&failed)).is_none(),
        "the plugin after the failed one did not start:\n{}",
        session.log_text()
    );
    wait_plugin_state(&mut session, &name, "running");
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("window", "Window");
    wait_for_window(&mut session, "the next plugin places the window", "window", |window| {
        (window.x - 60.0).abs() < 0.5 && (window.y - 60.0).abs() < 0.5
    });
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

#[test]
fn a_panic_in_the_lock_screen_leaves_the_session_locked_and_its_screen_still_checks_passwords() {
    let mut session = started(Start::Compositor, &[]);
    let ipc = session.ipc();
    let mut typist = Typist::connect(&session.wayland());
    let (mut mapper, keys) = window_with_the_keyboard(&session, &mut typist);
    take_lock(&ipc);
    let up = the_screen_is_up(&session, "the plugin's lock screen is up", |_| true);

    // The callback panics: the core contains it, and the plugin, with its screen, runs on.
    session.command("panic", "");
    session.wait_noted("panicking");
    session.wait_log("the core records the contained panic", |line| {
        line.contains("panicked; contained, the next event is still delivered")
    });
    typing_at_the_lock_reaches_nothing(&session, &mut typist, &mut mapper, &keys);
    let seen = view(&ipc);
    assert!(
        seen.engaged && seen.screen == up.screen,
        "the screen is the one that was up before the panic: {seen:?}, before {up:?}"
    );
    the_screen_checks_a_password(&mut session);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_lock_screen_degraded_by_slow_callbacks_loads_again_and_puts_its_screen_back_while_the_session_stays_locked() {
    let mut session = started(Start::Compositor, &[]);
    let ipc = session.ipc();
    let mut typist = Typist::connect(&session.wayland());
    let (mut mapper, keys) = window_with_the_keyboard(&session, &mut typist);
    let before = wait_plugin_state(&mut session, "fixture_plugin_fault", "running")["generation"].clone();
    take_lock(&ipc);
    let up = the_screen_is_up(&session, "the plugin's lock screen is up", |_| true);

    // Three callbacks past the budget within 30 s degrade the plugin.
    for strike in 1..=3 {
        let _ = fs::remove_file(session.fixture().join("slowed"));
        session.command("slow", "2400");
        session.wait_log("the strike is counted", |line| {
            line.contains("timer_add of generation") && line.contains(&format!("strike {strike} within 30 s"))
        });
        session.wait_noted("slowed");
    }
    session.wait_log("the host retires the degraded lock screen", |line| {
        line.contains("the plugin fixture_plugin_fault is degraded and its generation retired")
            && line.contains("restarts in 1 s")
    });

    // Retired, its screen goes with its generation. The session stays locked behind the cover and nothing typed reaches the
    // window, whether the plugin is down or loading again.
    typing_at_the_lock_reaches_nothing(&session, &mut typist, &mut mapper, &keys);
    session.wait_log("the plugin loads again after its back-off", |line| {
        line.contains("the plugin fixture_plugin_fault loads again: its back-off has passed")
    });
    let again = wait_plugin_state(&mut session, "fixture_plugin_fault", "running");
    assert!(
        again["generation"].as_u64() > before.as_u64(),
        "a new generation: {before} then {again}"
    );
    // The new generation puts its own screen up under the lock and takes the keyboard again.
    let back = the_screen_is_up(&session, "the restarted plugin's screen is up", |seen| {
        seen.screen.iter().all(|node| !up.screen.contains(node))
    });
    typing_at_the_lock_reaches_nothing(&session, &mut typist, &mut mapper, &keys);
    the_screen_checks_a_password(&mut session);
    assert!(view(&ipc).screen == back.screen, "the restarted screen stays up");
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_lock_screen_that_cannot_load_leaves_the_cover_until_its_block_is_edited() {
    let mut session = Gnoblin::start(Start::Compositor, &plugins().fault, &[], &[("fail-init", "")]);
    session.wait_serving();
    let ipc = session.ipc();
    wait_plugin_state(&mut session, "fixture_plugin_fault", "failed");
    let mut typist = Typist::connect(&session.wayland());
    // No plugin runs to give the window the keyboard; the fixture does once it loads, under the lock.
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("org.example.app", "App");
    let keys = mapper.keyboard();
    take_lock(&ipc);
    session.wait_for("the session locked", |_| view(&ipc).state == "locked");

    // Nobody draws a lock screen: the blank cover is all there is, nothing typed reaches the window and nothing unlocks.
    typing_at_the_lock_reaches_nothing(&session, &mut typist, &mut mapper, &keys);
    let seen = view(&ipc);
    assert!(
        !seen.engaged && seen.screen.is_empty(),
        "a lock screen is up although the plugin failed to load: {seen:?}"
    );

    // The way back, from another virtual terminal or over SSH: fix the plugin and edit its block in config.kdl. The host loads a
    // failed plugin again when its block changes, and its screen comes up under the lock.
    fs::remove_file(session.fixture().join("fail-init")).expect("the fixture can load again");
    edit_the_block(&session);
    wait_plugin_state(&mut session, "fixture_plugin_fault", "running");
    the_screen_is_up(&session, "the plugin's lock screen is up", |_| true);
    typing_at_the_lock_reaches_nothing(&session, &mut typist, &mut mapper, &keys);
    the_screen_checks_a_password(&mut session);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_callback_that_runs_six_seconds_costs_its_own_plugin_a_strike_and_the_other_plugins_run_on() {
    let mut session = started_with_a_neighbour();
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("org.example.chatty", "Chatty");

    // The callback returns after six seconds, past the five a socket client may leave its link unread, while the session keeps
    // talking to the plugin host.
    session.command("slow", "6000");
    session.wait_noted("slowing");
    keep_talking_until(
        &mut session,
        &mut mapper,
        "the slow callback returned",
        PATIENCE,
        |session| session.noted("slowed").is_some(),
    );

    // It is a strike against its own plugin, which runs on.
    session.wait_log("the slow callback is a strike against the fixture", |line| {
        line.contains("the plugin fixture_plugin_fault: the callback timer_add of generation")
            && line.contains("strike 1 within 30 s")
    });
    session.wait_log("the budget saw the slow callback return", |line| {
        line.contains("the plugin fixture_plugin_fault: timer_add of generation") && line.contains("returned after")
    });
    let after = ticks(&session);
    session.wait_for("the fixture's timer runs on", |session| ticks(session) > after + 3);

    // The other plugin waited for it and runs on, still reading the tree: it hears of a window that opens now.
    mapper.map_window("foot", "after the slow callback");
    session.wait_log("the example hears of the new window", |line| {
        line.contains("model: a terminal joined: after the slow callback")
    });
    for name in ["fixture_plugin_fault", "native_model"] {
        assert_eq!(
            plugin_row(&session, name).map(|row| row["state"].clone()),
            Some("running".into()),
            "{name}:\n{}",
            session.log_text()
        );
    }
    assert!(
        session.find(let_go).is_none(),
        "the compositor let go of the plugin host:\n{}",
        session.log_text()
    );
    assert!(
        session.exited().is_none(),
        "the compositor runs on:\n{}",
        session.log_text()
    );
}

#[test]
fn a_callback_that_never_returns_keeps_the_tree_for_thirty_seconds_and_then_the_compositor_lets_go_of_the_plugins() {
    let mut session = started_with_a_neighbour();
    let ipc = session.ipc();
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("org.example.chatty", "Chatty");
    // The fixture holds the lock screen: its node under the lock node is what the plugin host has in the tree.
    take_lock(&ipc);
    session.wait_for("the fixture's lock screen is up", |_| {
        let seen = view(&ipc);
        seen.state == "locked" && seen.engaged && !seen.screen.is_empty()
    });

    session.command("hang", "");
    session.wait_noted("hanging");
    let since = Instant::now();
    // The session talks to the plugin host all along and the compositor answers at once. Well inside the limit the host keeps the
    // tree, and the lock screen it drew with it. The margin covers what waited for the host since just before the hang.
    let mut said = 0u32;
    while session.find(let_go).is_none() {
        said += 1;
        mapper.set_title(0, &format!("Chatty {said}"));
        let asked = Instant::now();
        let seen = view(&ipc);
        assert!(
            asked.elapsed() < SERVE_WITHIN,
            "the compositor took {:?} to answer",
            asked.elapsed()
        );
        assert_eq!(seen.state, "locked", "the session stays locked while the plugin hangs");
        if since.elapsed() < HOST_STALL_LIMIT - Duration::from_secs(5) {
            assert!(
                !seen.screen.is_empty(),
                "the lock screen was reaped {:?} into the hang: the plugin host was let go early\n{}",
                since.elapsed(),
                session.log_text()
            );
        }
        assert!(
            since.elapsed() < HOST_STALL_LIMIT + PATIENCE,
            "the compositor never let go of the plugin host\n{}",
            session.log_text()
        );
        assert!(session.exited().is_none(), "{}", session.log_text());
        std::thread::sleep(Duration::from_millis(100));
    }

    // Let go: the fixture's screen is reaped, the session stays locked behind its cover, and the tree is free for another holder.
    session.wait_for("the fixture's screen is reaped", |_| view(&ipc).screen.is_empty());
    assert_eq!(view(&ipc).state, "locked", "the session stays locked after the let-go");
    support::TreeHold::take(&ipc).release(&ipc);
    assert!(
        session.exited().is_none(),
        "the compositor runs on:\n{}",
        session.log_text()
    );
}

#[test]
fn a_callback_that_returns_after_the_compositor_let_go_of_the_plugins_has_every_plugin_start_again() {
    let mut session = started_with_a_neighbour();
    let before = wait_plugin_state(&mut session, "fixture_plugin_fault", "running")["generation"]
        .as_u64()
        .expect("the fixture's generation");
    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("org.example.chatty", "Chatty");

    // The callback returns four seconds after the limit, and the session talks to the plugin host until it is let go.
    let slow = HOST_STALL_LIMIT + Duration::from_secs(4);
    session.command("slow", &slow.as_millis().to_string());
    session.wait_noted("slowing");
    keep_talking_until(
        &mut session,
        &mut mapper,
        "the compositor lets go of the plugin host",
        HOST_STALL_LIMIT + PATIENCE,
        |session| session.find(let_go).is_some(),
    );
    session.wait_noted("slowed");

    // Back on its thread, the host stops every plugin and starts them all again over a fresh link.
    session.wait_log("the plugin host starts every plugin again", |line| {
        line.contains("so every plugin stops and starts again over a fresh link")
    });
    session.wait_for("the fixture runs in a new generation", |session| {
        plugin_row(session, "fixture_plugin_fault").is_some_and(|row| {
            row["state"] == "running" && row["generation"].as_u64().is_some_and(|generation| generation > before)
        })
    });
    wait_plugin_state(&mut session, "native_model", "running");

    // Both serve again: the example hears of a window that opens now, and the fixture places it.
    mapper.map_window("foot", "after the plugins started again");
    session.wait_log("the example hears of the new window", |line| {
        line.contains("model: a terminal joined: after the plugins started again")
    });
    wait_for_window(&mut session, "the fixture places the new window", "foot", |window| {
        (window.y - 200.0).abs() < 0.5 && window.x > 299.5
    });
    assert!(
        session.exited().is_none(),
        "the compositor runs on:\n{}",
        session.log_text()
    );
}
