//! Program plugins written in Python, JavaScript and TypeScript: examples 50 to 53 run in a real headless session from their
//! directories, beside real Wayland clients and pressed with a virtual keyboard. Each imports `gnoblin` from the SDK homes the
//! session puts on its path (no pip, no npm, no node_modules beside the plugin), and what each test asserts is what the session's
//! tree, its log and `gnoblinctl` say.
//!
//! The SDKs must be built and staged first: `just python-sdk` and `just node-sdk` (`cargo xtask stage` stages what they built
//! beside the binary, under `sdk/`).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::support::Mapper;
use crate::support::native_plugin::{
    BIN, Gnoblin, Home, KEY_1, KEY_3, KEY_DOWN, KEY_ENTER, KEY_M, KEY_R, KEY_RIGHT, KEY_T, Launch, Typist, ctl,
    plugin_row, scene_ids, screen_size, wait_plugin_state,
};
use crate::{near, repo_root};

/// The evdev codes of `2`, `4` and Escape.
const KEY_2: u32 = 3;
const KEY_4: u32 = 5;
const KEY_ESC: u32 = 1;

/// How long a new window may take to reach the place a program's layout gives it: a few frames, and the round trip to the program.
const PLACED_WITHIN: Duration = Duration::from_secs(2);

/// Fails unless the SDK homes are staged beside the session's binary, saying how to stage them.
fn require_sdks() {
    let profile = Path::new(BIN).parent().expect("the binary's directory");
    for file in ["sdk/python/gnoblin.abi3.so", "sdk/node/gnoblin/register.mjs"] {
        assert!(
            profile.join(file).is_file(),
            "{} is missing: run `just python-sdk` and `just node-sdk` before this suite",
            profile.join(file).display()
        );
    }
}

/// A copy of the example directory `example` (every file in it and its subdirectories) under the home as `live/<name>`.
fn copy_example(home: &Home, example: &str, name: &str) -> PathBuf {
    fn copy_tree(from: &Path, to: &Path) {
        fs::create_dir_all(to).expect("the directory");
        for entry in fs::read_dir(from).expect("the example's directory") {
            let path = entry.expect("an entry").path();
            let target = to.join(path.file_name().expect("a name"));
            if path.is_dir() {
                copy_tree(&path, &target);
            } else {
                fs::copy(&path, &target).expect("the example's file");
            }
        }
    }
    let live = home.root().join("live").join(name);
    copy_tree(&repo_root().join("examples").join(example), &live);
    live
}

/// A session whose `config.kdl` runs each of `plugins` (a block name and the file or directory it runs) and `extra`, with
/// `env` added to its environment.
fn start(home: Home, plugins: &[(&str, &Path)], env: &[(&str, &str)]) -> Gnoblin {
    require_sdks();
    let mut text = String::new();
    for (name, path) in plugins {
        text.push_str(&format!("{name} {{\n    path \"{}\"\n}}\n", path.display()));
    }
    home.write("config/gnoblin/config.kdl", &text);
    let mut launch = Launch::compositor(&[]);
    for (key, value) in env {
        launch = launch.with_env(key, value);
    }
    let mut session = Gnoblin::launch(home, launch);
    session.wait_serving();
    session
}

/// How many lines of the log contain `words`.
fn count(session: &Gnoblin, words: &str) -> usize {
    session.log().iter().filter(|line| line.text.contains(words)).count()
}

/// The windows' rectangles (`x`, `y`, `width`, `height`) by application id.
fn rects(session: &Gnoblin) -> Vec<(String, [f64; 4])> {
    crate::support::scene(&session.ipc())
        .into_iter()
        .map(|window| (window.app_id, [window.x, window.y, window.width, window.height]))
        .collect()
}

/// The rectangle of the window `app_id`.
fn rect_of(session: &Gnoblin, app_id: &str) -> Option<[f64; 4]> {
    rects(session)
        .into_iter()
        .find(|(id, _)| id == app_id)
        .map(|(_, rect)| rect)
}

/// Waits, for at most `within`, until the window `app_id` is where `placed` says, and returns how long that took.
#[track_caller]
fn wait_placed(session: &mut Gnoblin, app_id: &str, within: Duration, placed: impl Fn([f64; 4]) -> bool) -> Duration {
    let start = Instant::now();
    loop {
        if rect_of(session, app_id).is_some_and(&placed) {
            return start.elapsed();
        }
        assert!(
            start.elapsed() < within,
            "{app_id} was not placed within {within:?}: the tree holds {:?}\n{}",
            rects(session),
            session.log_text()
        );
        assert!(session.exited().is_none(), "{}", session.log_text());
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The left edges of equal columns of `count` windows across a screen `width` wide, `outer` from its edges and `gap` apart, each
/// edge floored on its own: what example 50's Python layout computes.
fn column_lefts(width: f64, count: usize, outer: f64, gap: f64) -> Vec<f64> {
    let n = count as f64;
    let column = (width - 2.0 * outer - gap * (n - 1.0)) / n;
    (0..count)
        .map(|index| (outer + index as f64 * (column + gap)).floor())
        .collect()
}

/// `gnoblinctl plugin call ARGS`: the exit code and the trimmed answer.
fn call(session: &Gnoblin, args: &[&str]) -> (u8, String) {
    let mut all = vec!["plugin", "call"];
    all.extend_from_slice(args);
    let (code, out, err) = ctl(session, &all);
    (code, format!("{}{}", out.trim(), err.trim()))
}

/// The generation `plugin list` shows for the plugin `name`.
fn generation(session: &Gnoblin, name: &str) -> u64 {
    plugin_row(session, name)
        .and_then(|row| row["generation"].as_u64())
        .unwrap_or_default()
}

/// Saves `text` over `file` the way an editor does: a new file renamed over the old one.
fn save(file: &Path, text: &str) {
    let part = file.with_extension("part");
    fs::write(&part, text).expect("the edit is written");
    fs::rename(&part, file).expect("the edit takes the name");
}

/// Replaces `from` with `to` in `file`, which must hold it.
fn edit(file: &Path, from: &str, to: &str) {
    let text = fs::read_to_string(file).expect("the plugin's file");
    assert!(text.contains(from), "{} holds {from:?}", file.display());
    save(file, &text.replace(from, to));
}

/// Example 50: a Python plugin's own layout tiles real windows in columns as they open, within a few frames each, with no answer
/// missing; its chords switch the workspace to std's layouts; a listener says where each window opened, and its export answers.
#[test]
fn example_50_a_python_layout_tiles_real_windows_as_they_open_and_chords_switch_to_std_layouts() {
    let home = Home::new();
    let live = copy_example(&home, "50-python-std", "python-std");
    let mut session = start(home, &[("python-std", &live)], &[]);
    let row = wait_plugin_state(&mut session, "python-std", "running");
    assert_eq!(row["kind"], "python", "{row}");
    session.wait_log("the plugin runs", |line| {
        line.contains("python-std: running as process") && line.contains("with the layout columns")
    });
    let (width, _) = screen_size(&session.ipc());

    let mut mapper = Mapper::connect(&session.wayland());
    for (count, app) in ["first", "second", "third"].into_iter().enumerate() {
        mapper.map_window(app, app);
        let lefts = column_lefts(width, count + 1, 20.0, 10.0);
        let took = wait_placed(&mut session, app, PLACED_WITHIN, |rect| near(rect[0], lefts[count]));
        for (index, earlier) in ["first", "second", "third"].into_iter().take(count + 1).enumerate() {
            wait_placed(&mut session, earlier, PLACED_WITHIN, |rect| near(rect[0], lefts[index]));
        }
        eprintln!("{app} reached its column in {took:?}");
        session.wait_log("the listener heard the window", |line| {
            line.contains(&format!("python-std: {app} opened on main"))
        });
    }
    assert_eq!(count(&session, "compute failed"), 0, "{}", session.log_text());
    assert_eq!(count(&session, "got none"), 0, "{}", session.log_text());

    // Super+4: the library's monocle puts every window on the whole area; Super+1 brings the Python columns back.
    let mut typist = Typist::connect(&session.wayland());
    typist.super_plus(KEY_4);
    session.wait_log("monocle", |line| line.contains("python-std: the layout is monocle"));
    session.wait_for("every window on one place", |session| {
        let rects = rects(session);
        rects.len() == 3 && rects.iter().all(|(_, rect)| near(rect[0], rects[0].1[0]))
    });
    assert_eq!(call(&session, &["python-std::layout"]), (0, "monocle".to_owned()));
    typist.super_plus(KEY_1);
    let lefts = column_lefts(width, 3, 20.0, 10.0);
    wait_placed(&mut session, "third", PLACED_WITHIN, |rect| near(rect[0], lefts[2]));
    assert_eq!(call(&session, &["python-std::layout"]), (0, "columns".to_owned()));
    mapper.roundtrip();
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Example 51: a JavaScript plugin of ES modules (`main.js` imports `keys.js` and the bare `gnoblin`) tiles real windows in the
/// library's grid and its chord, bound in the imported module, switches to a monocle.
#[test]
fn example_51_a_javascript_plugin_of_es_modules_tiles_real_windows_and_its_imported_chord_switches_the_layout() {
    let home = Home::new();
    let live = copy_example(&home, "51-javascript", "javascript");
    let mut session = start(home, &[("javascript", &live)], &[]);
    let row = wait_plugin_state(&mut session, "javascript", "running");
    assert_eq!(row["kind"], "node", "{row}");
    session.wait_log("the plugin runs", |line| {
        line.contains("javascript: running as process") && line.contains("with the layout grid")
    });

    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("first", "first");
    mapper.map_window("second", "second");
    // A grid of two columns: side by side, on one row.
    session.wait_for("two windows side by side", |session| {
        let rects = rects(session);
        rects.len() == 2 && !near(rects[0].1[0], rects[1].1[0]) && near(rects[0].1[1], rects[1].1[1])
    });
    session.wait_log("the listener heard the window", |line| {
        line.contains("javascript: second opened on main")
    });

    let mut typist = Typist::connect(&session.wayland());
    typist.super_plus(KEY_M);
    session.wait_log("monocle", |line| line.contains("javascript: the layout is monocle"));
    session.wait_for("both windows on one place", |session| {
        let rects = rects(session);
        rects.len() == 2 && near(rects[0].1[0], rects[1].1[0]) && near(rects[0].1[1], rects[1].1[1])
    });
    assert_eq!(call(&session, &["javascript::layout"]), (0, "monocle".to_owned()));
    mapper.roundtrip();
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Example 52: a TypeScript plugin of two modules (`main.ts` imports `tiles.ts`), run by Node with its types stripped and no build
/// step, tiles real windows side by side up to three and then in rows, with a layout written in TypeScript.
#[test]
fn example_52_a_typescript_plugin_of_two_modules_tiles_columns_then_rows_with_no_build_step() {
    let home = Home::new();
    let live = copy_example(&home, "52-typescript", "typescript");
    let mut session = start(home, &[("typescript", &live)], &[]);
    let row = wait_plugin_state(&mut session, "typescript", "running");
    assert_eq!(row["kind"], "node", "{row}");
    session.wait_log("the plugin runs", |line| {
        line.contains("typescript: running with at most 3 columns")
    });
    assert!(
        !live.join("main.js").exists() && !live.join("tiles.js").exists(),
        "nothing was compiled"
    );

    let mut mapper = Mapper::connect(&session.wayland());
    for app in ["a", "b", "c"] {
        mapper.map_window(app, app);
    }
    // Three windows: one row of three columns.
    session.wait_for("three columns on one row", |session| {
        let rects = rects(session);
        rects.len() == 3
            && rects.iter().all(|(_, rect)| near(rect[1], rects[0].1[1]))
            && rects
                .iter()
                .map(|(_, rect)| rect[0].round() as i64)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == 3
    });
    // A fourth: two rows, the fourth window under the first.
    mapper.map_window("d", "d");
    let first = rect_of(&session, "a").expect("a");
    wait_placed(&mut session, "d", PLACED_WITHIN, |rect| {
        near(rect[0], first[0]) && rect[1] > first[1] + 1.0
    });
    assert_eq!(call(&session, &["typescript::columns"]), (0, "3".to_owned()));
    assert_eq!(count(&session, "compute failed"), 0, "{}", session.log_text());
    mapper.roundtrip();
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Example 53: a key binding whose whole logic is Python. Super+r starts resizing a real window; the arrows are bound only while it
/// runs and grow the window, Escape puts its size back, Return keeps it; after either, the arrows are released to the windows.
#[test]
fn example_53_a_python_binding_resizes_a_real_window_with_keys_it_binds_only_while_resizing() {
    let home = Home::new();
    let live = home.copy(
        &repo_root().join("examples/53-python-binding/resize_keys.py"),
        "live/resize_keys.py",
    );
    let mut session = start(home, &[("resizer", &live)], &[]);
    let row = wait_plugin_state(&mut session, "resizer", "running");
    assert_eq!(row["kind"], "python", "{row}");
    session.wait_log("idle", |line| line.contains("resizer: idle, Super+r resizes"));
    session.wait_claims(1, 0);

    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("sized", "sized");
    let before = wait_placed(&mut session, "sized", PLACED_WITHIN, |rect| rect[2] > 0.0);
    let start = rect_of(&session, "sized").expect("the window");
    let _ = before;
    assert_eq!(call(&session, &["resizer::state"]), (0, "idle".to_owned()));

    let mut typist = Typist::connect(&session.wayland());
    typist.super_plus(KEY_R);
    session.wait_log("resizing", |line| line.contains("resizer: resizing sized"));
    // Super+r and the six keys of a resize.
    session.wait_claims(7, 0);
    assert_eq!(call(&session, &["resizer::state"]), (0, "resizing".to_owned()));
    typist.tap(KEY_RIGHT);
    typist.tap(KEY_RIGHT);
    typist.tap(KEY_DOWN);
    wait_placed(&mut session, "sized", PLACED_WITHIN, |rect| {
        near(rect[2], start[2] + 100.0) && near(rect[3], start[3] + 50.0)
    });
    typist.tap(KEY_ESC);
    session.wait_log("put back", |line| line.contains("resizer: put back"));
    wait_placed(&mut session, "sized", PLACED_WITHIN, |rect| {
        near(rect[2], start[2]) && near(rect[3], start[3])
    });
    // The six keys are released: an arrow now reaches the window and resizes nothing.
    session.wait_claims(7, 6);
    assert_eq!(call(&session, &["resizer::state"]), (0, "idle".to_owned()));

    typist.super_plus(KEY_R);
    session.wait_for("a second resize", |session| {
        count(session, "resizer: resizing sized") == 2
    });
    session.wait_claims(13, 6);
    typist.tap(KEY_RIGHT);
    typist.tap(KEY_ENTER);
    session.wait_log("kept", |line| line.contains("resizer: kept"));
    wait_placed(&mut session, "sized", PLACED_WITHIN, |rect| {
        near(rect[2], start[2] + 50.0)
    });
    session.wait_claims(13, 12);
    typist.tap(KEY_RIGHT);
    mapper.roundtrip();
    assert!(near(
        rect_of(&session, "sized").expect("the window")[2],
        start[2] + 50.0
    ));
    assert_eq!(count(&session, "resizer: sized is"), 4, "{}", session.log_text());
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Goal example 11, Python: editing the layout's file of a running Python plugin while a Wayland client stays connected. A new
/// generation (a new process) takes over and lays the open windows out with the new rule; the client and its windows stay; the old
/// generation's listener and chords are gone, so a window that opens after is heard once, by the new process.
#[test]
fn example_11_editing_a_python_plugin_reloads_it_while_a_client_stays_and_nothing_runs_twice() {
    let home = Home::new();
    let live = copy_example(&home, "50-python-std", "python-std");
    let mut session = start(home, &[("python-std", &live)], &[]);
    wait_plugin_state(&mut session, "python-std", "running");
    let first = generation(&session, "python-std");
    let (width, _) = screen_size(&session.ipc());
    let lefts = column_lefts(width, 2, 20.0, 10.0);

    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("left", "left");
    mapper.map_window("right", "right");
    wait_placed(&mut session, "right", PLACED_WITHIN, |rect| near(rect[0], lefts[1]));
    wait_placed(&mut session, "left", PLACED_WITHIN, |rect| near(rect[0], lefts[0]));
    let ids = scene_ids(&session.ipc());

    // The new rule: the newest window on the left.
    edit(
        &live.join("layouts.py"),
        "for index, client in enumerate(context.children):",
        "for index, client in enumerate(reversed(context.children)):",
    );
    session.wait_log("the plugin reloaded", |line| {
        line.contains("the plugin python-std reloaded: generation")
    });
    assert!(generation(&session, "python-std") > first);
    wait_placed(&mut session, "right", PLACED_WITHIN, |rect| near(rect[0], lefts[0]));
    wait_placed(&mut session, "left", PLACED_WITHIN, |rect| near(rect[0], lefts[1]));
    mapper.roundtrip();
    assert_eq!(scene_ids(&session.ipc()), ids, "the same client and windows");

    let processes: Vec<String> = session
        .log()
        .iter()
        .filter_map(|line| {
            line.text
                .split("python-std: running as process ")
                .nth(1)
                .map(str::to_owned)
        })
        .map(|rest| rest.split(' ').next().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(processes.len(), 2, "{}", session.log_text());
    assert_ne!(processes[0], processes[1], "a new process");

    mapper.map_window("late", "late");
    session.wait_log("the new listener heard the window", |line| {
        line.contains("python-std: late opened on main")
    });
    mapper.roundtrip();
    std::thread::sleep(Duration::from_millis(300));
    let heard: Vec<String> = session
        .log()
        .into_iter()
        .filter(|line| line.text.contains("python-std: late opened on main"))
        .map(|line| line.text)
        .collect();
    assert_eq!(heard.len(), 1, "one listener heard it: {heard:?}");
    assert!(heard[0].contains(&format!("(process {})", processes[1])), "{heard:?}");

    let mut typist = Typist::connect(&session.wayland());
    typist.super_plus(KEY_2);
    session.wait_log("the chord", |line| {
        line.contains("python-std: the layout is master-stack")
    });
    typist.super_plus(KEY_3);
    session.wait_log("the chord", |line| line.contains("python-std: the layout is grid"));
    assert_eq!(
        count(&session, "python-std: the layout is master-stack"),
        1,
        "{}",
        session.log_text()
    );
    mapper.roundtrip();
    assert_eq!(scene_ids(&session.ipc()).len(), 3);
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Goal example 11, TypeScript: editing the module a running TypeScript plugin imports, while a Wayland client stays connected. The
/// new generation lays the windows out with the edited rule (one column: rows), the client stays, and the old listener is gone.
#[test]
fn example_11_editing_a_typescript_module_reloads_the_plugin_while_a_client_stays_and_nothing_runs_twice() {
    let home = Home::new();
    let live = copy_example(&home, "52-typescript", "typescript");
    let mut session = start(home, &[("typescript", &live)], &[]);
    wait_plugin_state(&mut session, "typescript", "running");
    let first = generation(&session, "typescript");

    let mut mapper = Mapper::connect(&session.wayland());
    mapper.map_window("a", "a");
    mapper.map_window("b", "b");
    session.wait_for("side by side", |session| {
        let rects = rects(session);
        rects.len() == 2 && !near(rects[0].1[0], rects[1].1[0]) && near(rects[0].1[1], rects[1].1[1])
    });
    let ids = scene_ids(&session.ipc());

    edit(
        &live.join("tiles.ts"),
        "export const MAX_COLUMNS = 3;",
        "export const MAX_COLUMNS = 1;",
    );
    session.wait_log("the plugin reloaded", |line| {
        line.contains("the plugin typescript reloaded: generation")
    });
    assert!(generation(&session, "typescript") > first);
    session.wait_log("the new generation runs", |line| {
        line.contains("typescript: running with at most 1 columns")
    });
    session.wait_for("one above the other", |session| {
        let rects = rects(session);
        rects.len() == 2 && near(rects[0].1[0], rects[1].1[0]) && !near(rects[0].1[1], rects[1].1[1])
    });
    mapper.roundtrip();
    assert_eq!(scene_ids(&session.ipc()), ids, "the same client and windows");

    mapper.map_window("c", "c");
    session.wait_log("the new listener heard the window", |line| {
        line.contains("typescript: c opened")
    });
    mapper.roundtrip();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(count(&session, "typescript: c opened"), 1, "{}", session.log_text());
    assert_eq!(
        count(&session, "typescript: c opened, at most 1 columns"),
        1,
        "{}",
        session.log_text()
    );
    assert_eq!(call(&session, &["typescript::columns"]), (0, "1".to_owned()));
    let mut typist = Typist::connect(&session.wayland());
    typist.super_plus(KEY_T);
    mapper.roundtrip();
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// A Python plugin whose entry raises: the plugin is `crashed`, and the session's log has the program's traceback, with the line
/// that raised.
#[test]
fn a_python_plugin_that_raises_in_main_is_crashed_with_its_traceback_in_the_log() {
    let home = Home::new();
    let live = home.write(
        "live/raises.py",
        "import gnoblin\n\n\n@gnoblin.main\ndef plugin(g):\n    raise RuntimeError(\"the plugin cannot start\")\n",
    );
    let mut session = start(home, &[("raises", &live)], &[]);
    let row = wait_plugin_state(&mut session, "raises", "crashed");
    assert_eq!(row["kind"], "python", "{row}");
    session.wait_log("the traceback", |line| {
        line.contains("Traceback (most recent call last)")
    });
    session.wait_log("the line that raised", |line| {
        line.contains("raise RuntimeError(\"the plugin cannot start\")")
    });
    session.wait_log("the exception", |line| {
        line.contains("RuntimeError: the plugin cannot start")
    });
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// Goal example 18 for a script: a running Python plugin saved with a syntax error does not reload. The generation that serves keeps
/// its chord and its export; saving a good file after reloads it.
#[test]
fn a_python_reload_with_a_syntax_error_keeps_the_old_generation_serving() {
    let home = Home::new();
    let good = "import gnoblin\n\nPRESSES = 0\n\n\n@gnoblin.export(\"counter::presses\")\ndef presses(g):\n    return PRESSES\n\n\n\
                def press(g, event):\n    global PRESSES\n    PRESSES += 1\n    g.log(f\"counter: {PRESSES} presses ({VERSION})\")\n    \
                return True\n\n\nVERSION = \"one\"\n\n\n@gnoblin.main\ndef plugin(g):\n    g.input().primary().bind(\"Super+t\", press)\n    \
                g.log(f\"counter: running ({VERSION})\")\n";
    let live = home.write("live/counter.py", good);
    let mut session = start(home, &[("counter", &live)], &[]);
    wait_plugin_state(&mut session, "counter", "running");
    session.wait_log("running", |line| line.contains("counter: running (one)"));
    let first = generation(&session, "counter");
    let mut typist = Typist::connect(&session.wayland());
    typist.super_plus(KEY_T);
    session.wait_log("a press", |line| line.contains("counter: 1 presses (one)"));

    save(&live, &good.replace("def plugin(g):", "def plugin(g)"));
    session.wait_log("the reload failed", |line| {
        line.contains("the plugin counter did not reload and keeps running")
    });
    session.wait_log("Python said why", |line| line.contains("SyntaxError"));
    let row = wait_plugin_state(&mut session, "counter", "running");
    assert_eq!(row["generation"].as_u64(), Some(first), "{row}");
    assert_eq!(call(&session, &["counter::presses"]), (0, "1".to_owned()));
    typist.super_plus(KEY_T);
    session.wait_log("the old generation still takes the chord", |line| {
        line.contains("counter: 2 presses (one)")
    });

    save(&live, &good.replace("VERSION = \"one\"", "VERSION = \"two\""));
    session.wait_log("the good file runs", |line| line.contains("counter: running (two)"));
    wait_plugin_state(&mut session, "counter", "running");
    assert!(generation(&session, "counter") > first);
    typist.super_plus(KEY_T);
    session.wait_log("the new generation takes the chord", |line| {
        line.contains("counter: 1 presses (two)")
    });
    assert_eq!(count(&session, "counter: 3 presses"), 0, "{}", session.log_text());
    assert!(session.exited().is_none(), "{}", session.log_text());
}

/// The variables the session starts a program with: the Python SDK's home first on `PYTHONPATH` and the Node SDK's hook first in
/// `NODE_OPTIONS`, with the user's own values kept after them; a JavaScript file with a `#!/usr/bin/env node` line and no
/// extension imports `gnoblin` the same way.
#[test]
fn a_program_finds_the_sdks_first_on_its_paths_and_keeps_the_users_own_values() {
    let home = Home::new();
    let python = home.write(
        "live/paths.py",
        "import os\n\nimport gnoblin\n\n\n@gnoblin.main\ndef plugin(g):\n    g.log(\"paths: PYTHONPATH=\" + os.environ[\"PYTHONPATH\"])\n",
    );
    let node = home.write(
        "live/options",
        "#!/usr/bin/env node\nimport { main } from \"gnoblin\";\n\nmain((g) => g.log(`options: NODE_OPTIONS=${process.env.NODE_OPTIONS}`));\n",
    );
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&node, fs::Permissions::from_mode(0o755)).expect("the execute bit");
    }
    let mut session = start(
        home,
        &[("paths", &python), ("options", &node)],
        &[("PYTHONPATH", "/opt/mine"), ("NODE_OPTIONS", "--no-deprecation")],
    );
    wait_plugin_state(&mut session, "paths", "running");
    wait_plugin_state(&mut session, "options", "running");
    let profile = Path::new(BIN).parent().expect("the binary's directory");
    let line = session.wait_log("PYTHONPATH", |line| line.contains("paths: PYTHONPATH="));
    assert!(
        line.text.contains(&format!(
            "PYTHONPATH={}:/opt/mine",
            profile.join("sdk/python").display()
        )),
        "{}",
        line.text
    );
    let line = session.wait_log("NODE_OPTIONS", |line| line.contains("options: NODE_OPTIONS="));
    assert!(
        line.text.contains(&format!(
            "NODE_OPTIONS=--import=file://{} --no-deprecation",
            profile.join("sdk/node/gnoblin/register.mjs").display()
        )),
        "{}",
        line.text
    );
}
