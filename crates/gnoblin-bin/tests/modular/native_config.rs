//! A plugin's own block of `config.kdl` (example 44): the plugin reads its keys with their places, reports a wrong one with its
//! file and line, calls another plugin's export, and hears a live edit of its block through `on_config` without a reload. A plugin
//! with no `on_config` (the fault fixture) is reloaded when its keys change. The greeting example 44 emits as an event reaches
//! the fault fixture's listener, and a generation of the fixture that retired hears no more of it.

use std::time::Instant;

use crate::support::native_plugin::{Gnoblin, PATIENCE, POLL, plugins, save_over, wait_plugin_state};

use super::bundled_plugins::start;

/// The session's `config.kdl`: the fault fixture (with `fault_keys` in its block) and example 44, whose block says `greeting`,
/// a `count` of the wrong kind, a key it does not know and a `call` of the fixture's export. `above` is written first.
fn config(above: &str, greeting: &str, fault_keys: &str) -> String {
    format!(
        "{above}fault {{\n    path \"{}\"\n{fault_keys}}}\nnative-config {{\n    path \"{}\"\n    greeting \"{greeting}\"\n    count \"three\"\n    colour \"red\"\n    call \"fault::echo\" \"hi\" \"5\"\n}}\n",
        plugins().fault.display(),
        plugins().config.display()
    )
}

/// The generation `plugin list` shows for `name`, once it runs.
#[track_caller]
fn generation(session: &mut Gnoblin, name: &str) -> u64 {
    wait_plugin_state(session, name, "running")["generation"]
        .as_u64()
        .expect("a generation")
}

#[test]
fn a_plugin_reads_its_block_reports_a_wrong_key_at_its_line_and_hears_an_edit_without_a_reload() {
    let (_prefix, mut session) = start(&config("", "hello", ""));
    let fault = generation(&mut session, "fault");
    session.wait_log("the plugin read its greeting and where it is written", |line| {
        line.contains("config: greeting = hello at config.kdl:6")
    });
    session.wait_log("a value of the wrong kind is reported at its line", |line| {
        line.contains("config.kdl:7: `count` takes a whole number, not a string")
    });
    session.wait_log("a key the plugin does not know is reported at its line", |line| {
        line.contains("config.kdl:8: `colour` is no key of this plugin's section")
    });
    session.wait_log("the plugin called the other plugin's export", |line| {
        line.contains(&format!(
            "config: fault::echo answered generation {fault}: text:hi int:5"
        ))
    });
    let reader = generation(&mut session, "native-config");

    // A line added above the blocks moves them and changes the greeting: the plugin hears the new block, with the new places, and
    // is not reloaded.
    let file = session.home().config().join("config.kdl");
    save_over(&file, &config("// above\n", "bye", ""));
    session.wait_log("the plugin heard its block change", |line| {
        line.contains("config: greeting = bye at config.kdl:7")
    });
    // The host logs that it told the plugin after the plugin's `on_config` returns, so its line can follow the plugin's.
    session.wait_log("the host told the plugin instead of reloading it", |line| {
        line.contains("the plugin native-config was told its keys in config.kdl changed")
    });
    assert_eq!(generation(&mut session, "native-config"), reader, "no reload");
    assert_eq!(
        generation(&mut session, "fault"),
        fault,
        "the fault fixture's keys did not change"
    );

    // The fault fixture has no `on_config`: a key of its own reloads it.
    save_over(&file, &config("// above\n", "bye", "    extra 1\n"));
    session.wait_log("the fixture reloads for its keys", |line| {
        line.contains("the plugin fault reloads: its keys in config.kdl changed and it has no on_config callback")
    });
    let deadline = Instant::now() + PATIENCE;
    while generation(&mut session, "fault") <= fault {
        assert!(
            Instant::now() < deadline,
            "no new generation of the fixture: {}",
            session.log_text()
        );
        std::thread::sleep(POLL);
    }
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// The generation of `name` once it is past `old`.
#[track_caller]
fn generation_after(session: &mut Gnoblin, name: &str, old: u64) -> u64 {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let now = generation(session, name);
        if now > old {
            return now;
        }
        assert!(
            Instant::now() < deadline,
            "no new generation of {name}: {}",
            session.log_text()
        );
        std::thread::sleep(POLL);
    }
}

#[test]
fn an_event_one_plugin_emits_reaches_another_and_a_retired_generation_hears_no_more() {
    let heard = |generation: u64, greeting: &str| {
        format!("fault generation {generation} heard native-config::greeting: text:{greeting}")
    };
    let (_prefix, mut session) = start(&config("", "hello", ""));
    let fault = generation(&mut session, "fault");
    generation(&mut session, "native-config");
    let file = session.home().config().join("config.kdl");

    // Example 44 emits its greeting each time it reads its block; the fixture, another plugin, hears it.
    save_over(&file, &config("", "hi", ""));
    session.wait_log("the fixture heard the event example 44 emitted", |line| {
        line.contains(&heard(fault, "hi"))
    });

    // A key of the fixture's own reloads it: the old generation retires and the new one listens in its place.
    save_over(&file, &config("", "hi", "    extra 1\n"));
    let newer = generation_after(&mut session, "fault", fault);

    save_over(&file, &config("", "bye", "    extra 1\n"));
    session.wait_log("the new generation heard the next event", |line| {
        line.contains(&heard(newer, "bye"))
    });
    let log = session.log_text();
    assert!(
        !log.contains(&heard(fault, "bye")),
        "the retired generation hears no more: {log}"
    );
    assert!(!log.contains("failed on the event"), "no listener failed: {log}");
    assert!(session.exited().is_none(), "{log}");
}
