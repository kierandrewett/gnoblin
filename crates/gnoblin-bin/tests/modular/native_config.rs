//! A plugin's own block of `config.kdl` (example 44): the plugin reads its keys with their places, reports a wrong one with its
//! file and line, calls another plugin's export, and hears a live edit of its block through `on_config` without a reload. A plugin
//! with no `on_config` (the fault fixture) is reloaded when its keys change.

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
    assert!(
        session
            .log_text()
            .contains("the plugin native-config was told its keys in config.kdl changed")
    );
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
