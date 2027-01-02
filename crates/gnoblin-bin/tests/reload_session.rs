//! Reloading a plugin of a real session (examples 10 and 18).
//!
//! The plugin is example 10, built the way a developer builds it and loaded from its block in `config.kdl` (`hot_reload { path ...
//! }`). Windows are real Wayland windows of a client that stays connected for the whole test, and what each assertion reads is what
//! the compositor's tree holds (through observer connections) and what `gnoblinctl plugin list` shows, so the claims are the
//! session's: a client's connection and surface survive, the new behaviour is in force, nothing is made twice, and a replacement that
//! cannot take over leaves the running plugin serving.
//!
//! `config.kdl` is the only control, and three doors reach the reload, each used here: the file watcher (every enabled plugin's file
//! is watched, so a rebuilt library reloads with no key asking for it), an edit of the block (`path` pointed at another file), and
//! the plugin itself (`request_reload`, the chord of example 10).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

mod support;
use support::native_plugin::*;
use support::{Mapper, snapshot};

/// The plugin's name: its block in `config.kdl`.
const NAME: &str = "hot_reload";

/// Replaces `live` with `from` the way a linker's last step does: a whole file appears under the name at once.
fn swap_in(from: &Path, live: &Path) {
    let part = live.with_extension("part");
    fs::copy(from, &part).expect("the replacement is written");
    fs::rename(&part, live).expect("the replacement takes the name");
}

/// Writes `bytes` as the library, whole.
fn swap_in_bytes(bytes: &[u8], live: &Path) {
    let part = live.with_extension("part");
    fs::write(&part, bytes).expect("the replacement is written");
    fs::rename(&part, live).expect("the replacement takes the name");
}

/// The plugin's block: its file.
fn block(path: &Path) -> String {
    format!("{NAME} {{\n    path \"{}\"\n}}\n", path.display())
}

/// The nodes of `class` named `name` in the tree: (id, x, y, z).
fn named(session: &Gnoblin, class: &str, name: &str) -> Vec<(u64, f64, f64, f64)> {
    let value = |node: &gnoblin_proto::tree::snapshot_node::Properties, key: &str| {
        node.props
            .iter()
            .find(|prop| prop.key == key)
            .map_or(0.0, |prop| prop.value_double)
    };
    snapshot(&session.ipc())
        .iter()
        .filter(|node| {
            node.class == class
                && node
                    .props
                    .iter()
                    .any(|prop| prop.key == "name" && prop.value_text == name)
        })
        .map(|node| (node.id, value(node, "x"), value(node, "y"), value(node, "z")))
        .collect()
}

/// How many log lines satisfy `matches`.
fn count(session: &Gnoblin, matches: impl Fn(&str) -> bool) -> usize {
    session.log().iter().filter(|line| matches(&line.text)).count()
}

/// Waits for `n` log lines that satisfy `matches`.
#[track_caller]
fn wait_count(session: &mut Gnoblin, what: &str, n: usize, matches: impl Fn(&str) -> bool) {
    session.wait_for(what, |session| count(session, &matches) >= n);
}

/// Waits for the host's line that the plugin reloaded to `generation`.
#[track_caller]
fn wait_reloaded(session: &mut Gnoblin, what: &str, generation: u32) {
    let wanted = format!("the plugin {NAME} reloaded: generation {generation}");
    session.wait_log(what, |line| line.contains(&wanted));
}

/// Whether a log line is the host's report of a reload that did not take over.
fn did_not_reload(line: &str) -> bool {
    line.contains(&format!("the plugin {NAME} did not reload and keeps running"))
}

/// The plugin's account of its generation chain in `plugin list`, once it says `wanted`.
#[track_caller]
fn wait_status(session: &mut Gnoblin, wanted: &[&str]) -> String {
    let mut status = String::new();
    session.wait_for(&format!("plugin list says {wanted:?}"), |session| {
        status = plugin_row(session, NAME)
            .and_then(|row| row["status"].as_str().map(str::to_owned))
            .unwrap_or_default();
        wanted.iter().all(|text| status.contains(text))
    });
    status
}

/// Where the nth window example 10 places is, for a cascade of `step` pixels.
fn spot(n: u32, step: f64) -> f64 {
    60.0 + step * f64::from(n)
}

fn at(window: &support::Window, n: u32, step: f64) -> bool {
    (window.x - spot(n, step)).abs() < 0.5 && (window.y - spot(n, step)).abs() < 0.5
}

/// A session of example 10 as it is, with a client connected and two windows placed by it.
struct Running {
    session: Gnoblin,
    live: PathBuf,
    config: PathBuf,
    client: Mapper,
    ids: Vec<u64>,
    /// The plugin's first generation. Generation numbers are the process's (the std host's own context takes one first), so each
    /// reload is counted from this.
    first: u32,
}

impl Running {
    /// Copies `from` to `relative` under the session's home and returns the copy.
    fn copy(&self, from: &Path, relative: &str) -> PathBuf {
        self.session.home().copy(from, relative)
    }
}

/// `plugin list`'s words for generation `n` of the plugin running.
fn runs(n: u32) -> String {
    format!("generation {n} is running")
}

/// Starts the compositor with the plugin's block in `config.kdl` and places two windows with its first generation.
fn running() -> Running {
    let hot = hot();
    let home = Home::new();
    let live = home.copy(&hot.v1, "live/libhot_reload.so");
    let config = home.write("config/gnoblin/config.kdl", &block(&live));
    let mut session = Gnoblin::launch(home, Launch::compositor(&[]));
    session.wait_serving();
    let started = session.wait_log("the first generation serves", |line| {
        line.contains(&format!("the plugin {NAME} runs from "))
    });
    let first = generation_of(&started.text);
    let mut client = Mapper::connect(&session.wayland());
    client.map_window("first", "First");
    let first_window = wait_for_window(
        &mut session,
        "the first generation places the first window",
        "first",
        |window| at(window, 0, 40.0),
    );
    client.map_window("second", "Second");
    let second = wait_for_window(&mut session, "and the second a step down", "second", |window| {
        at(window, 1, 40.0)
    });
    Running {
        session,
        live,
        config,
        client,
        ids: vec![first_window.id, second.id],
        first,
    }
}

#[test]
fn example_10_a_rebuilt_library_reloads_with_the_clients_connected_and_nothing_made_twice() {
    let hot = hot();
    let mut run = running();
    let before = named(&run.session, "buffer", "reload-badge");
    assert_eq!(before.len(), 1, "the first generation made the badge once: {before:?}");
    assert!(
        (before[0].1 - 10.0).abs() < 0.5,
        "the badge shows version 1 (x = 10): {before:?}"
    );
    assert_eq!(
        named(&run.session, "buffer", "reload-toast").len(),
        1,
        "the first generation made its ephemeral toast"
    );

    // The rebuild: the file the plugin was loaded from is replaced by one that behaves differently.
    swap_in(&hot.v2, &run.live);
    let second = run.first + 1;
    wait_reloaded(
        &mut run.session,
        "the watcher reloaded the plugin to its second generation",
        second,
    );
    run.session.wait_for("the second generation is serving", |session| {
        named(session, "buffer", "reload-badge")
            .first()
            .is_some_and(|badge| (badge.1 - 20.0).abs() < 0.5)
    });

    // The client's connection and its surfaces survived: the same connection still answers, the windows are the same nodes in the
    // same places, and a window opened now is placed by the new code (an 80 pixel cascade), counting on from the state the first
    // generation kept (two placed already).
    run.client.roundtrip();
    let windows = support::scene(&run.session.ipc());
    for (app, id, n) in [("first", run.ids[0], 0), ("second", run.ids[1], 1)] {
        let window = windows
            .iter()
            .find(|window| window.app_id == app)
            .unwrap_or_else(|| panic!("`{app}` is gone: {windows:?}"));
        assert_eq!(window.id, id, "`{app}` is the same node");
        assert!(at(window, n, 40.0), "`{app}` has not moved: {window:?}");
    }
    run.client.map_window("third", "Third");
    wait_for_window(
        &mut run.session,
        "the second generation places the third window by its own step",
        "third",
        |window| at(window, 2, 80.0),
    );

    // Nothing was made twice: one badge, the same node, and the ephemeral toast the new code did not adopt is gone.
    let after = named(&run.session, "buffer", "reload-badge");
    assert_eq!(after.len(), 1, "one badge: {after:?}");
    assert_eq!(
        after[0].0, before[0].0,
        "the badge is the node the first generation made"
    );
    assert!(
        named(&run.session, "buffer", "reload-toast").is_empty(),
        "the toast the second generation did not adopt was removed"
    );

    // The second door: the block's `path` pointed at another build of the same code.
    let other = run.copy(&hot.v2, "other/libhot_reload.so");
    save_over(&run.config, &block(&other));
    let third = run.first + 2;
    wait_reloaded(&mut run.session, "the edited block reloaded the plugin", third);
    run.client.roundtrip();
    run.client.map_window("fourth", "Fourth");
    wait_for_window(
        &mut run.session,
        "the third generation counts on from the kept state, once",
        "fourth",
        |window| at(window, 3, 80.0),
    );
    wait_status(&mut run.session, &[&runs(third), "2 reload(s) committed, 0 failed"]);
    let row = plugin_row(&run.session, NAME).expect("the plugin's row");
    assert_eq!(row["path"], other.display().to_string(), "{row}");
    assert_eq!(row["generation"], third, "{row}");
    assert_eq!(
        named(&run.session, "buffer", "reload-badge").len(),
        1,
        "still one badge after two reloads"
    );
    assert!(
        run.session.exited().is_none(),
        "the session runs on:\n{}",
        run.session.log_text()
    );
}

#[test]
fn example_10_switching_the_plugin_off_takes_every_node_it_made_with_it_and_on_again_makes_them_once() {
    let mut run = running();
    assert_eq!(
        named(&run.session, "buffer", "reload-badge").len(),
        1,
        "the badge is up"
    );
    assert_eq!(
        named(&run.session, "buffer", "reload-toast").len(),
        1,
        "and so is the toast"
    );

    // Off: `enabled false` in the block, saved. Nothing takes over from the plugin, so its nodes go, the badge that a reload keeps too.
    let off = format!(
        "{NAME} {{\n    path \"{}\"\n    enabled false\n}}\n",
        run.live.display()
    );
    save_over(&run.config, &off);
    run.session.wait_log("the plugin is switched off", |line| {
        line.contains(&format!("the plugin {NAME} is disabled"))
    });
    run.session.wait_for("the plugin's nodes are gone", |session| {
        named(session, "buffer", "reload-badge").is_empty() && named(session, "buffer", "reload-toast").is_empty()
    });
    // The windows are the client's, and stay.
    run.client.roundtrip();
    let windows = support::scene(&run.session.ipc());
    for (app, id) in [("first", run.ids[0]), ("second", run.ids[1])] {
        let window = windows
            .iter()
            .find(|window| window.app_id == app)
            .unwrap_or_else(|| panic!("`{app}` went with the plugin: {windows:?}"));
        assert_eq!(window.id, id, "`{app}` is the same node");
    }

    // On again: the nodes are made, once.
    save_over(&run.config, &block(&run.live));
    run.session.wait_for("the plugin makes its nodes again", |session| {
        named(session, "buffer", "reload-badge").len() == 1 && named(session, "buffer", "reload-toast").len() == 1
    });
    assert!(
        run.session.exited().is_none(),
        "the session runs on:\n{}",
        run.session.log_text()
    );
}

/// The `z` of the reload badge: what `<Super>n` counts.
fn badge_z(session: &Gnoblin) -> Option<f64> {
    named(session, "buffer", "reload-badge").first().map(|badge| badge.3)
}

/// Types `<Super>n` until the badge's `z` reaches `wanted`. The new generation claims the chord when its `init` has run and the
/// compositor has read the claim, so a press typed too early reaches a client and is lost; the typist tries again after it has
/// looked, and never types once `z` is where it should be.
#[track_caller]
fn count_a_press(session: &mut Gnoblin, typist: &mut Typist, wanted: f64) {
    session.wait_for(&format!("a press of `<Super>n` is counted (z = {wanted})"), |session| {
        if badge_z(session).is_some_and(|z| (z - wanted).abs() < 0.5) {
            return true;
        }
        typist.super_plus(KEY_N);
        std::thread::sleep(Duration::from_millis(250));
        badge_z(session).is_some_and(|z| (z - wanted).abs() < 0.5)
    });
    assert!(
        badge_z(session).is_some_and(|z| (z - wanted).abs() < 0.5),
        "exactly one listener counted it: z = {:?}\n{}",
        badge_z(session),
        session.log_text()
    );
}

/// In a real session: a plugin reloaded twice by edits of its block keeps what it asked the core to keep, finds the nodes it
/// adopted with the identity they had, is not called by the generations it replaced (a thread of a retired generation is refused
/// with `Retired` and what it posted never runs), and the Wayland client is connected throughout.
#[test]
fn example_10_two_reloads_by_config_kdl_keep_state_and_node_identity_and_never_call_a_retired_generation() {
    let mut run = running();
    let before = named(&run.session, "buffer", "reload-badge");
    assert_eq!(before.len(), 1, "the first generation made the badge once: {before:?}");
    let badge = before[0].0;
    let mut typist = Typist::connect(&run.session.wayland());

    // The first generation counts one press and keeps the count (`keep_state("presses")`); two windows are placed and counted (`opened`).
    count_a_press(&mut run.session, &mut typist, 1.0);

    // The first reload, of a rebuilt library (80 pixel cascade) the block now points at.
    let second = run.copy(&hot().v2, "b/libhot_reload.so");
    save_over(&run.config, &block(&second));
    wait_reloaded(&mut run.session, "the first edit reloaded the plugin", run.first + 1);
    run.client.roundtrip();
    run.client.map_window("third", "Third");
    wait_for_window(
        &mut run.session,
        "the second generation counts the third window on from the kept state, by its own step",
        "third",
        |window| at(window, 2, 80.0),
    );

    // The second reload, of the same build at another path.
    let third = run.copy(&hot().v2, "c/libhot_reload.so");
    save_over(&run.config, &block(&third));
    let serving = run.first + 2;
    wait_reloaded(&mut run.session, "the second edit reloaded the plugin", serving);
    run.client.roundtrip();
    run.client.map_window("fourth", "Fourth");
    wait_for_window(
        &mut run.session,
        "the third generation counts on from state two reloads old",
        "fourth",
        |window| at(window, 3, 80.0),
    );

    // The press count went through two reloads: the third generation reads 1 and counts 2, and only one listener (its own) counted it.
    count_a_press(&mut run.session, &mut typist, 2.0);

    // The badge is the node the first generation adopted, once, and the client's windows are the nodes they were.
    let after = named(&run.session, "buffer", "reload-badge");
    assert_eq!(after.len(), 1, "one badge after two reloads: {after:?}");
    assert_eq!(after[0].0, badge, "the badge kept its node id through both reloads");
    run.client.roundtrip();
    let windows = support::scene(&run.session.ipc());
    for (app, id) in [("first", run.ids[0]), ("second", run.ids[1])] {
        let window = windows
            .iter()
            .find(|window| window.app_id == app)
            .unwrap_or_else(|| panic!("`{app}` is gone: {windows:?}"));
        assert_eq!(window.id, id, "`{app}` is the node it was");
    }

    // The retired generations: the thread each one started was refused with `Retired` once its generation was replaced, and the
    // closure it posted then never ran. The generation that serves is not refused.
    for generation in [run.first, run.first + 1] {
        let wanted = format!("poster of generation {generation} refused (Retired): the refused closure ran: false");
        run.session
            .wait_log(&format!("the poster of generation {generation} is refused"), |line| {
                line.contains(&wanted)
            });
    }
    assert!(
        count(&run.session, |line| line
            .contains(&format!("poster of generation {serving} refused")))
            == 0,
        "the serving generation's poster works: {}",
        run.session.log_text()
    );
    wait_status(&mut run.session, &[&runs(serving), "2 reload(s) committed, 0 failed"]);
    assert!(run.session.exited().is_none(), "{}", run.session.log_text());
}

#[test]
fn example_10_the_plugin_asks_for_its_own_reload_with_a_chord() {
    let mut run = running();
    // Nothing changed on disk: the plugin asks for its reload itself, as a developer binds a key to.
    let mut typist = Typist::connect(&run.session.wayland());
    typist.super_plus(KEY_R);
    wait_reloaded(&mut run.session, "the chord reloaded the plugin", run.first + 1);
    run.client.roundtrip();
}

/// Kieran, 2026-12-06: plugins are always watched. A block with no key but `path` has its file watched from the start, and each
/// replacement of the file reloads the plugin; a block that still says `watch false` is accepted (the warning that names the
/// removed key is `gnoblinctl config validate`'s, held by `gnoblinctl`'s `config_validate` test) and turns nothing off.
#[test]
fn a_plugin_with_no_watch_key_reloads_when_its_file_is_replaced_and_watch_false_turns_nothing_off() {
    let hot = hot();
    let mut run = running();
    let wanted = format!("watching {} for a change", run.live.display());
    run.session
        .wait_log("the host watches the library", |line| line.contains(&wanted));
    swap_in(&hot.v2, &run.live);
    wait_reloaded(&mut run.session, "the rebuild reloaded the plugin", run.first + 1);
    run.client.roundtrip();
    run.client.map_window("third", "Third");
    wait_for_window(
        &mut run.session,
        "the reloaded plugin places by its own step",
        "third",
        |window| at(window, 2, 80.0),
    );

    // `watch false` is a removed key: the save is read (the host applies a save within its debounce), and the next rebuild
    // reloads all the same.
    save_over(
        &run.config,
        &format!("{NAME} {{\n    path \"{}\"\n    watch false\n}}\n", run.live.display()),
    );
    std::thread::sleep(Duration::from_millis(1500));
    swap_in(&hot.v1, &run.live);
    wait_reloaded(&mut run.session, "the next rebuild reloaded the plugin", run.first + 2);
    assert!(
        count(&run.session, |line| line.contains("no longer watching")) == 0,
        "{}",
        run.session.log_text()
    );
}

#[test]
fn example_18_replacements_that_cannot_take_over_leave_the_running_plugin_serving_and_a_good_one_works_after() {
    let hot = hot();
    let mut run = running();
    let failed = |session: &Gnoblin| count(session, did_not_reload);
    let still = format!("still running generation {}", run.first);
    let reasons = |session: &Gnoblin, needle: &str| {
        count(session, |line| {
            did_not_reload(line) && line.contains(&still) && line.contains(needle)
        })
    };

    // 1. A replacement whose `init` registers a listener and then returns an error.
    swap_in(&hot.bad, &run.live);
    wait_count(
        &mut run.session,
        "the failed init is reported with its reason",
        1,
        |line| did_not_reload(line) && line.contains("init failed"),
    );
    assert!(
        reasons(&run.session, &run.live.display().to_string()) >= 1,
        "the report names the module and the generation that still runs:\n{}",
        run.session.log_text()
    );
    // 2. One that panics in `init`.
    swap_in(&hot.panics, &run.live);
    wait_count(&mut run.session, "the panic in init is reported", 1, |line| {
        did_not_reload(line) && line.contains("E_PANIC")
    });
    // 3. A file a build is still writing: cut inside the ELF header.
    let whole = fs::read(&hot.v2).expect("the library");
    swap_in_bytes(&whole[..40], &run.live);
    wait_count(&mut run.session, "the truncated file is reported", 1, |line| {
        did_not_reload(line) && line.contains("file too short")
    });
    // 4. A file that is not a library at all.
    swap_in_bytes(&b"this is not a library\n".repeat(50), &run.live);
    wait_count(&mut run.session, "the garbage is reported", 1, |line| {
        did_not_reload(line) && line.contains("invalid ELF header")
    });
    assert!(failed(&run.session) >= 4, "{}", run.session.log_text());

    // Through all of it the first generation served, and the client never noticed: the connection answers, the windows are where
    // they were, the badge is the first generation's, and a window opened now is placed by the first generation (a 40 pixel step).
    run.client.roundtrip();
    let windows = support::scene(&run.session.ipc());
    for (app, id, n) in [("first", run.ids[0], 0), ("second", run.ids[1], 1)] {
        let window = windows
            .iter()
            .find(|window| window.app_id == app)
            .expect("the window is there");
        assert_eq!(window.id, id);
        assert!(at(window, n, 40.0), "{window:?}");
    }
    run.client.map_window("third", "Third");
    wait_for_window(
        &mut run.session,
        "the running generation places the third window",
        "third",
        |window| at(window, 2, 40.0),
    );
    let badge = named(&run.session, "buffer", "reload-badge");
    assert_eq!(badge.len(), 1, "no node of a failed generation is left: {badge:?}");
    assert!((badge[0].1 - 10.0).abs() < 0.5, "{badge:?}");
    assert!(
        !run.session.log_text().contains(&format!("the plugin {NAME} reloaded")) && run.session.exited().is_none(),
        "{}",
        run.session.log_text()
    );

    // `plugin list` says so: the plugin runs its first generation, and its error is the last refusal, in the host's words.
    wait_status(&mut run.session, &[&runs(run.first), "0 reload(s) committed"]);
    let row = plugin_row(&run.session, NAME).expect("the plugin's row");
    assert_eq!(row["state"], "running", "{row}");
    let error = row["error"].as_str().unwrap_or_default();
    assert!(
        error.contains(&format!("failed, {still}")) && error.contains("invalid ELF header"),
        "the refusal is the host's text: {row}"
    );

    // 5. A good build takes over after all of that, and the new behaviour is in force. The two replacements whose `init` ran (and
    //    failed, and panicked) were generations of their own, thrown away, so the good one is the fourth generation number.
    swap_in(&hot.v2, &run.live);
    wait_reloaded(&mut run.session, "a good replacement reloads", run.first + 3);
    run.session.wait_for("the new generation is serving", |session| {
        named(session, "buffer", "reload-badge")
            .first()
            .is_some_and(|badge| (badge.1 - 20.0).abs() < 0.5)
    });
    run.client.roundtrip();
    run.client.map_window("fourth", "Fourth");
    wait_for_window(
        &mut run.session,
        "the new generation places by its own step",
        "fourth",
        |window| at(window, 3, 80.0),
    );
    assert_eq!(
        plugin_row(&run.session, NAME).expect("the plugin's row")["error"],
        "",
        "a reload that took over clears the error"
    );
}

#[test]
fn a_session_with_no_plugin_installed_lists_each_bundled_one_as_missing() {
    let mut session = Gnoblin::launch(Home::new(), Launch::compositor(&[]));
    session.wait_serving();
    session.wait_for("the host listed the plugin set", |session| {
        plugin_rows(session).len() == gnoblin_kdl::BUNDLED.len()
    });
    for row in plugin_rows(&session) {
        // An opt-in bundled plugin (the visual bell) is off with no section, so it is not looked for.
        if gnoblin_kdl::OPT_IN.contains(&row["name"].as_str().unwrap_or("")) {
            assert_eq!(row["state"], "disabled", "{row}");
            continue;
        }
        assert_eq!(row["state"], "missing", "{row}");
        assert!(
            row["error"]
                .as_str()
                .is_some_and(|error| error.contains("is not installed")),
            "{row}"
        );
    }
}

/// Whether a mapped path is one of the unique copies the host makes of a plugin library (`.../gen-N/...`).
fn is_plugin_copy(path: &str) -> bool {
    path.contains("/gen-")
}

/// The libraries of plugins that the session has mapped: how many copies, and the address space they hold.
fn plugin_mappings(session: &Gnoblin) -> (usize, u64) {
    let maps = fs::read_to_string(format!("/proc/{}/maps", session.pid())).unwrap_or_default();
    let mut copies = std::collections::BTreeSet::new();
    let mut bytes = 0u64;
    for line in maps.lines() {
        let mut fields = line.split_whitespace();
        let Some((start, end)) = fields.next().and_then(|range| range.split_once('-')) else {
            continue;
        };
        let Some(path) = fields.nth(4).filter(|path| is_plugin_copy(path)) else {
            continue;
        };
        let from = u64::from_str_radix(start, 16).unwrap_or(0);
        let to = u64::from_str_radix(end, 16).unwrap_or(0);
        copies.insert(path.to_owned());
        bytes += to.saturating_sub(from);
    }
    (copies.len(), bytes)
}

/// Waits until every plugin of `names` is in `state`, for at most `patience`, and returns the ones that are not.
fn settle(session: &mut Gnoblin, names: &[String], state: &str, patience: Duration) -> Vec<String> {
    let deadline = std::time::Instant::now() + patience;
    loop {
        let rows = plugin_rows(session);
        let missing: Vec<String> = names
            .iter()
            .filter(|name| {
                !rows
                    .iter()
                    .any(|row| row["name"] == name.as_str() && row["state"] == state)
            })
            .cloned()
            .collect();
        if missing.is_empty() || std::time::Instant::now() >= deadline {
            return missing;
        }
        std::thread::sleep(POLL);
    }
}

/// The retired plugin libraries the host still holds, by its own log: each with the reason of its last "stays mapped" line, named as
/// the log names it (`generation 7 (p-minimal)`). A library the log says was unloaded since is not held.
fn held_libraries(session: &Gnoblin) -> Vec<(String, String)> {
    let mut held: Vec<(String, String)> = Vec::new();
    for line in session.log() {
        let kept = line.text.split_once("the library of ").and_then(|(_, rest)| {
            rest.split_once(" stays mapped for now: ")
                .or_else(|| rest.split_once(" is still mapped after "))
                .or_else(|| rest.split_once(" stays mapped: "))
        });
        if let Some((name, why)) = kept {
            held.retain(|(held_name, _)| held_name != name);
            held.push((name.to_owned(), why.to_owned()));
        } else if let Some((_, rest)) = line.text.split_once("unloaded generation ") {
            let name = format!(
                "generation {}",
                rest.split_once(": dlclose").map_or(rest, |(name, _)| name)
            );
            held.retain(|(held_name, _)| *held_name != name);
        }
    }
    held
}

#[test]
fn switching_plugins_off_and_on_again_leaves_none_of_their_libraries_mapped() {
    // The report behind this test: a session that switched 13 plugins off and on several times held 36 libraries of retired
    // plugins, 1.4 GB of mappings. Each switch off retires a generation and each switch on loads a new copy of the library.
    const ROUNDS: usize = 6;
    let plugins = plugins();
    let home = Home::new();
    fs::create_dir_all(home.user_plugins()).expect("the plugin folder");
    let installed = [
        ("p_minimal", &plugins.minimal),
        ("p_tiler", &plugins.tiler),
        ("p_idle", &plugins.idle),
        ("p_model", &plugins.model),
        ("p_verbs", &plugins.verbs),
    ];
    let mut names = Vec::new();
    for (file, plugin) in installed {
        std::os::unix::fs::symlink(plugin, home.user_plugins().join(format!("lib{file}.so"))).expect("a link");
        names.push(file.replace('_', "-"));
    }
    let all = |on: bool| names.iter().map(|name| format!("{name} {on}\n")).collect::<String>();
    let config = home.write("config/gnoblin/config.kdl", &all(true));
    let mut session = Gnoblin::launch(home, Launch::compositor(&[]));
    session.wait_serving();
    let stuck = settle(&mut session, &names, "running", PATIENCE);
    assert!(stuck.is_empty(), "{stuck:?} did not start:\n{}", session.log_text());
    let (start_copies, start_bytes) = plugin_mappings(&session);
    assert_eq!(
        start_copies,
        names.len(),
        "one copy of each plugin is mapped at the start"
    );

    let mut rounds = Vec::new();
    for round in 1..=ROUNDS {
        fs::write(&config, all(false)).expect("switch every plugin off");
        let still_on = settle(&mut session, &names, "disabled", Duration::from_secs(30));
        fs::write(&config, all(true)).expect("switch every plugin on");
        let not_back = settle(&mut session, &names, "running", Duration::from_secs(30));
        let (copies, bytes) = plugin_mappings(&session);
        rounds.push((round, copies, bytes >> 20, still_on.len(), not_back));
    }
    // A library whose plugin ran a thread goes once the thread has ended, which is a moment after the switch.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let (mut copies, mut bytes) = plugin_mappings(&session);
    while copies > names.len() && std::time::Instant::now() < deadline {
        std::thread::sleep(POLL);
        (copies, bytes) = plugin_mappings(&session);
    }
    println!(
        "TOGGLE {} plugins, {ROUNDS} rounds: at the start {start_copies} copies, {} MiB; at the end {copies} copies, {} MiB; \
         per round (round, copies, MiB, still on, not back): {rounds:?}",
        names.len(),
        start_bytes >> 20,
        bytes >> 20
    );
    assert!(
        rounds
            .iter()
            .all(|(_, _, _, still_on, not_back)| *still_on == 0 && not_back.is_empty()),
        "every plugin switched off and on again after each round (round, copies mapped, MiB mapped, still on, not back): {rounds:?}\n{}",
        session.log_text()
    );
    // What is still mapped is the running plugins' copies and the libraries the host says it holds. The host holds a retired library
    // while a word on a parked thread's stack falls in it, and such a word stays until that thread's stack changes. The host says so
    // in its log, and a library held for that is no leak. A copy that is mapped and the host does not account for is a leak, and so
    // is a library held for another reason (a thread in its code, a generation that still holds a registration).
    let held = held_libraries(&session);
    let account = format!(
        "{} plugins run and {ROUNDS} rounds of switching them off and on left {copies} copies mapped, {} MiB (at the start \
         {start_copies} copies, {} MiB). Per round (round, copies, MiB, still on, not back): {rounds:?}\nthe host holds {} retired \
         libraries: {held:#?}\nmapped: {:#?}",
        names.len(),
        bytes >> 20,
        start_bytes >> 20,
        held.len(),
        session
            .mapped_files()
            .iter()
            .filter(|path| is_plugin_copy(path))
            .collect::<Vec<_>>()
    );
    assert!(
        copies <= names.len() + held.len(),
        "a plugin library is mapped that the host does not account for: {account}"
    );
    assert!(
        held.iter().all(|(_, why)| why.contains("is inside it (Stack)")),
        "the host holds a library for a reason other than a word on a parked thread's stack: {account}"
    );
    assert!(
        held.len() <= names.len(),
        "the host holds more retired libraries than the plugins of one round: {account}"
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_plugin_the_host_calls_a_closure_of_leaves_no_library_mapped_after_it_is_switched_off() {
    // The host calling a closure of a plugin makes the SDK lend the answer on the plugin thread. The slot that holds it must not need
    // dropping, or glibc keeps the plugin's library mapped for as long as the thread runs.
    let plugins = plugins();
    let home = Home::new();
    fs::create_dir_all(home.user_plugins()).expect("the plugin folder");
    std::os::unix::fs::symlink(&plugins.root, home.user_plugins().join("libp_root.so")).expect("a link");
    let names = vec!["p-root".to_owned()];
    let config = home.write("config/gnoblin/config.kdl", "p-root true\n");
    let mut session = Gnoblin::launch(home, Launch::compositor(&[]));
    session.wait_serving();
    let stuck = settle(&mut session, &names, "running", PATIENCE);
    assert!(stuck.is_empty(), "{stuck:?} did not start:\n{}", session.log_text());
    // Its timer is a closure of the plugin that the host calls.
    session.wait_log("the host called the plugin's timer closure", |line| {
        line.contains("root: the timer fired after its time: true")
    });
    assert_eq!(plugin_mappings(&session).0, 1, "the plugin's library is mapped");
    fs::write(&config, "p-root false\n").expect("switch the plugin off");
    let still_on = settle(&mut session, &names, "disabled", Duration::from_secs(30));
    assert!(
        still_on.is_empty(),
        "{still_on:?} did not stop:\n{}",
        session.log_text()
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let mut copies = plugin_mappings(&session).0;
    while copies > 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(POLL);
        copies = plugin_mappings(&session).0;
    }
    assert_eq!(
        copies,
        0,
        "the stopped plugin's library is still mapped:\n{}",
        session.log_text()
    );
    assert!(session.exited().is_none(), "{}", session.log_text());
}

#[test]
fn a_library_that_a_thread_of_its_plugin_still_runs_in_stays_mapped_and_the_session_serves_on() {
    // A thread that never ends is inside its library for good: unmapping it would end the session. The library stays, and the log
    // says why.
    let hot = hot();
    let mut run = running();
    let lingering = run.first + 1;
    swap_in(&hot.lingering, &run.live);
    wait_reloaded(
        &mut run.session,
        "the generation with the thread that never ends",
        lingering,
    );
    swap_in(&hot.v1, &run.live);
    wait_reloaded(&mut run.session, "the reload that retires it", lingering + 1);
    let said = run.session.wait_log("the log says why the library stays", |line| {
        line.contains(&format!("the library of generation {lingering} ")) && line.contains("is inside it")
    });
    let (copies, bytes) = plugin_mappings(&run.session);
    assert!(
        copies >= 2,
        "the library a thread is in and the running one stay mapped: {copies} copies, {bytes} bytes: {}",
        said.text
    );
    wait_status(&mut run.session, &[&runs(lingering + 1)]);
    assert!(run.session.exited().is_none(), "{}", run.session.log_text());
}

#[test]
fn the_libraries_that_cannot_be_unmapped_are_bounded_at_32_and_the_load_past_the_limit_is_refused_while_the_plugin_serves_on()
 {
    // A retired generation's library goes once nothing can reach it. One that glibc keeps mapped, because the plugin thread (which
    // lives) has a thread-local destructor of that library registered, stays for good, and those are bounded at 32. Past the bound a
    // reload is refused with a text that says what to do, and nothing else changes: the running generation serves, the client stays
    // connected.
    let hot = hot();
    let mut run = running();
    // 32 reloads to the build that registers the destructor. The first generation started a thread, so glibc keeps its library
    // too: the 32 retired generations are the first one and the next 31.
    let last = run.first + 32;
    for generation in run.first + 1..=last {
        swap_in(&hot.pinned, &run.live);
        wait_reloaded(
            &mut run.session,
            &format!("the rebuild reloaded the plugin to generation {generation}"),
            generation,
        );
    }
    let still = format!("still running generation {last}");
    // After the 32nd reload the host holds 32 retired libraries, each counted as soon as it retires. Whether each has been pinned yet is
    // not certain: the host calls `dlclose` on a library only after it has read the stacks of the session's threads, and a parked thread
    // whose stack holds a word inside the library's mapping (an address that once meant something else is enough) keeps the library
    // waiting, retained and counted like a pinned one, for as long as that word stays. So the test waits for the count, not for "32 pinned".
    wait_status(&mut run.session, &["32 of 32 retired plugin libraries retained"]);

    // The 33rd library would be one past the bound: a replacement is refused, before anything is copied or mapped.
    swap_in(&hot.v2, &run.live);
    let refused = run.session.wait_log("the reload past the bound is refused", |line| {
        did_not_reload(line) && line.contains("32 retired plugin libraries are still mapped (the limit is 32)")
    });
    assert!(
        refused.text.contains("restart gnoblin"),
        "the refusal says what is mapped, the limit and what to do: {}",
        refused.text
    );
    assert!(
        refused.text.contains(&still),
        "and which generation serves: {}",
        refused.text
    );
    let (copies, bytes) = plugin_mappings(&run.session);
    assert_eq!(
        copies,
        33,
        "32 retired generations that glibc keeps and the running one are mapped ({bytes} bytes), and the refused reload mapped nothing: {:#?}",
        run.session.mapped_files()
    );
    // Every one stays mapped and counted, pinned by glibc or still waiting: the host unmapped none.
    assert_eq!(
        count(&run.session, |line| line.contains("unloaded generation")),
        0,
        "the host unmapped a library that cannot be unmapped:\n{}",
        run.session.log_text()
    );

    // The plugin that serves is the last generation, by its own step: a window opened now is placed by it, the client never noticed, and the
    // session runs on.
    run.client.roundtrip();
    run.client.map_window("third", "Third");
    wait_for_window(
        &mut run.session,
        "the last generation places the third window by its 80 pixel step",
        "third",
        |window| at(window, 2, 80.0),
    );
    wait_status(&mut run.session, &[&runs(last)]);
    assert!(run.session.exited().is_none(), "{}", run.session.log_text());
}

#[test]
fn example_18_a_library_with_no_plugin_entry_is_refused_by_reason_and_the_first_generation_keeps_serving() {
    // The staged std library is a real library that exports no `gnoplugin_entry_v1`: the loader refuses it by name.
    let not_a_plugin = PathBuf::from(staged_library_path()).join("libgnoblin-std.so.1");
    let mut run = running();
    swap_in(&not_a_plugin, &run.live);
    wait_count(&mut run.session, "the missing entry is reported", 1, |line| {
        did_not_reload(line) && line.contains("not a gnoblin plugin") && line.contains("gnoplugin_entry_v1")
    });
    wait_status(&mut run.session, &[&runs(run.first)]);
    run.client.roundtrip();
    assert!(run.session.exited().is_none(), "{}", run.session.log_text());
}

/// The plugin fixture built against the SDK of a hypothetical ABI 2.0: its entry reports major 2, which the 1.x core refuses.
fn major_plugin() -> Result<PathBuf, String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("reload-major");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = std::process::Command::new(cargo)
        .current_dir(&root)
        .args(["build", "--locked", "--manifest-path"])
        .arg(root.join("Cargo.toml"))
        .args(["-p", "gnoblin-fixture-plugin-min", "--features", "next-major"])
        .env("CARGO_TARGET_DIR", &target)
        .output()
        .map_err(|error| format!("cannot run cargo: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    Ok(target.join("debug/libplugin_min.so"))
}

#[test]
fn example_18_a_plugin_built_for_another_abi_major_is_refused_by_reason_and_the_first_generation_keeps_serving() {
    let major = major_plugin().expect("the ABI 2.0 plugin fixture builds");
    let mut run = running();
    swap_in(&major, &run.live);
    wait_count(&mut run.session, "the ABI major is reported", 1, |line| {
        did_not_reload(line) && line.contains("incompatible ABI") && line.contains("built for gnoblin ABI 2.")
    });
    wait_status(&mut run.session, &[&runs(run.first)]);
    run.client.roundtrip();
    assert!(run.session.exited().is_none(), "{}", run.session.log_text());
}
