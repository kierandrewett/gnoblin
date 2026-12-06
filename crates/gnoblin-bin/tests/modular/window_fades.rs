//! The bundled `window-fades` plugin owns the compositor's window motion: it runs by default and sets the fades and the
//! placement tween to 200 ms, and with `window-fades false` it does not run, so nothing sets them and they stay instant (the
//! core's default; std's configuration observer sends no `motion.*` key, see `gnoblin-std-impl` providers
//! `no_document_sends_a_motion_setting`). The length the compositor plays for each value is covered by the backend's motion
//! tests (`set_stock_motion`).

use std::time::Duration;

use super::bundled_plugins::start;

/// How long a test waits to see that something does not happen.
const QUIET: Duration = Duration::from_millis(1500);

#[test]
fn window_fades_runs_by_default_and_sets_the_motion_without_a_refusal() {
    let (_prefix, mut session) = start("");
    session.wait_log("the plugin sets the motion", |line| {
        line.contains("window-fades: windows fade and slide over 200 ms")
    });
    let log = session.log_text();
    assert!(!log.contains("window-fades: the core refused"), "{log}");
    assert!(session.exited().is_none(), "{log}");
}

#[test]
fn with_window_fades_false_nothing_sets_the_motion() {
    let (_prefix, mut session) = start("window-fades false\n");
    std::thread::sleep(QUIET);
    let log = session.log_text();
    assert!(
        !log.contains("window-fades: "),
        "the plugin ran with `window-fades false`\n{log}"
    );
    assert!(session.exited().is_none(), "{log}");
}
