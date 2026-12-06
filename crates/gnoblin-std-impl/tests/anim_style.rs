//! Animation, styling and the scene of the native std against the committed reference.
//!
//! The native plugin of `fixtures/plugin-anim` runs a scripted scenario in the launcher, over the fake compositor behind the tree link of
//! the core. Each step is one call a plugin makes (a transition, a style assignment, a camera) and the writes it sends are printed one to
//! a line: the timed writes with their duration, delay, curve and `tween` node, the plain ones with their value, the effects a style
//! became, the nodes a scene made. The writes of each step must be the ones `fixtures/reference/anim_style_transitions.json` holds
//! (node ids are renamed by the order the nodes were made), and so must what the steps logged. The fixture was recorded from the
//! former TypeScript std, which was the specification of this behaviour.
//!
//! The fake compositor records timed writes and does not play them, so the clock is virtual twice over: the compositor's word that a
//! track ended (`track_ended`) is sent by the scenario where the step says so, and each timed write prints the eased progress it has at
//! fixed times after it was sent, worked out from the curve, duration and delay it carries.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::LazyLock;

#[path = "../../gnoblin-core-impl/tests/support/mod.rs"]
mod support;
use support::*;

mod reference;

/// What a run printed: the writes of each step, in the order the steps ran, and what the steps logged.
struct Run {
    steps: Vec<(String, Vec<String>)>,
    log: Vec<String>,
}

/// Renames the ids of the nodes the run made to the order they were made in, and the digits of an error path (`Camera2D#12`) to `N`.
fn normalise(run: Run) -> Run {
    let mut made: BTreeMap<String, usize> = BTreeMap::new();
    for (_, lines) in &run.steps {
        for line in lines {
            if let Some(id) = line
                .strip_prefix("new id=")
                .and_then(|rest| rest.split_whitespace().next())
            {
                let next = made.len() + 1;
                made.entry(id.to_owned()).or_insert(next);
            }
        }
    }
    let rename = |line: &str| -> String {
        let mut out = String::new();
        let mut digits = String::new();
        let mut previous = ' ';
        let flush = |out: &mut String, digits: &mut String, previous: char| {
            if digits.is_empty() {
                return;
            }
            match made.get(digits.as_str()) {
                Some(index) if matches!(previous, '=' | '(') => out.push_str(&format!("#{index}")),
                _ => out.push_str(digits),
            }
            digits.clear();
        };
        for ch in line.chars() {
            if ch.is_ascii_digit() {
                if digits.is_empty() {
                    previous = out.chars().last().unwrap_or(' ');
                }
                digits.push(ch);
            } else {
                flush(&mut out, &mut digits, previous);
                out.push(ch);
            }
        }
        flush(&mut out, &mut digits, previous);
        // An effect's `program` and `pad` came after the reference was recorded; a kind other than `program` leaves them empty.
        out.replace(", program: [], pad: 0.0 }", " }")
    };
    let path_digits = |line: &str| -> String {
        let mut out = String::new();
        let mut after_hash = false;
        for ch in line.chars() {
            if ch.is_ascii_digit() && after_hash {
                continue;
            }
            after_hash = ch == '#' || (after_hash && ch.is_ascii_digit());
            out.push(ch);
            if ch == '#' {
                out.push('N');
            }
        }
        out
    };
    Run {
        steps: run
            .steps
            .into_iter()
            // The library writes the seat's `active_workspace`, `desktop_workspaces` and `shown_workspaces` for a plugin that makes
            // workspaces through the classes, which the plugin of this scenario does; the reference has no such writes (allowance of
            // the replay).
            .map(|(name, lines)| {
                let kept = lines.iter().filter(|line| {
                    !line.contains(" key=active_workspace ")
                        && !line.contains(" key=desktop_workspaces ")
                        && !line.contains(" key=shown_workspaces ")
                });
                (name, kept.map(|line| rename(line)).collect())
            })
            .collect(),
        log: run.log.iter().map(|line| path_digits(line)).collect(),
    }
}

struct Stage {
    dir: PathBuf,
    plugin: PathBuf,
}

fn build_stage() -> Result<Stage, String> {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("std-anim-stage");
    let _ = std::fs::remove_dir_all(&base);
    let target = base.join("target");
    cargo_build(
        &target,
        &[
            "-p",
            "gnoblin-core-impl",
            "-p",
            "gnoblin-std-impl",
            "-p",
            "gnoblin-fixture-launcher",
            "-p",
            "gnoblin-fixture-plugin-anim",
            "--features",
            "gnoblin-core-impl/test-driver",
        ],
        &[],
    )?;
    let debug = target.join("debug");
    let dir = base.join("prefix");
    copy_to(&debug.join("libgnoblin_core_impl.so"), &dir.join(CORE_FILE));
    copy_to(&debug.join(LAUNCHER), &dir.join(LAUNCHER));
    copy_to(&debug.join("libgnoblin_std_impl.so"), &dir.join("libgnoblin-std.so.1"));
    let plugin = copy_to(&debug.join("libplugin_anim.so"), &dir.join("plugins/libplugin_anim.so"));
    Ok(Stage { dir, plugin })
}

fn stage() -> &'static Stage {
    static STAGE: LazyLock<Result<Stage, String>> = LazyLock::new(build_stage);
    match &*STAGE {
        Ok(stage) => stage,
        Err(message) => panic!("cannot build the animation fixture: {message}"),
    }
}

/// Removes the `E_*: ` prefix the library puts on a failure's text, which the TypeScript errors do not have.
fn bare(line: &str) -> String {
    let mut out = String::new();
    for (at, word) in line.split(' ').enumerate() {
        if word.starts_with("E_") && word.ends_with(':') {
            continue;
        }
        if at > 0 && !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Runs the scenario over the native plugin in the launcher.
fn native() -> (Run, String) {
    let stage = stage();
    let (stdout, stderr, code) = run_with_env(
        &stage.dir,
        &["std_anim"],
        &[stage.plugin.as_path()],
        &[("LD_LIBRARY_PATH", stage.dir.as_path())],
    );
    assert_eq!(code, 0, "{stdout}\n{stderr}");
    let mut steps: Vec<(String, Vec<String>)> = Vec::new();
    for line in stdout.lines() {
        if let Some(name) = line.strip_prefix("step=") {
            steps.push((name.to_owned(), Vec::new()));
        } else if let Some(op) = line.strip_prefix("op ")
            && let Some((_, lines)) = steps.last_mut()
        {
            lines.push(op.to_owned());
        }
    }
    let log = stderr
        .lines()
        .filter_map(|line| line.split_once("anim-log ").map(|(_, rest)| bare(rest)))
        .collect();
    (Run { steps, log }, format!("{stdout}\n{stderr}"))
}

// ---- the proof --------------------------------------------------------------------------------------------------------------

fn lines_of<'a>(run: &'a Run, name: &str) -> &'a [String] {
    &run.steps
        .iter()
        .find(|(step, _)| step == name)
        .unwrap_or_else(|| panic!("no step {name}"))
        .1
}

/// The committed reference: the writes of each step and what the steps logged.
fn reference() -> Run {
    let fixture = reference::fixtures().read_json("anim_style_transitions");
    let texts = |value: &gnoblin_testkit::oracle::Value| -> Vec<String> {
        value
            .as_array()
            .expect("a list")
            .iter()
            .map(|line| line.as_str().expect("a line").to_owned())
            .collect()
    };
    Run {
        steps: fixture["steps"]
            .as_array()
            .expect("the steps")
            .iter()
            .map(|step| {
                (
                    step["step"].as_str().expect("a name").to_owned(),
                    texts(&step["writes"]),
                )
            })
            .collect(),
        log: texts(&fixture["log"]),
    }
}

#[test]
fn transitions_styles_and_the_scene_write_what_the_reference_holds() {
    let reference = reference();
    let (native, transcript) = native();
    let native = normalise(native);
    for (name, lines) in &native.steps {
        println!("native {name}: {} writes", lines.len());
        for line in lines {
            println!("    {line}");
        }
    }
    println!("native log: {:?}", native.log);
    let names = |run: &Run| run.steps.iter().map(|(name, _)| name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&native), names(&reference), "{transcript}");
    for ((name, native_lines), (_, reference_lines)) in native.steps.iter().zip(&reference.steps) {
        let (mut left, mut right) = (native_lines.clone(), reference_lines.clone());
        left.sort();
        right.sort();
        assert_eq!(
            left,
            right,
            "step {name}\nnative:\n{}\nreference:\n{}",
            native_lines.join("\n"),
            reference_lines.join("\n")
        );
    }
    assert_eq!(native.log, reference.log, "what the steps logged\n{transcript}");

    // The scenario is not vacuous: each kind of write the design names was made.
    let basic = lines_of(&native, "basic");
    assert_eq!(
        basic.iter().filter(|line| line.contains("seconds=Some(0.2)")).count(),
        3,
        "{basic:#?}"
    );
    assert!(
        basic
            .iter()
            .any(|line| line.starts_with("new ") && line.to_lowercase().ends_with("class=tween")),
        "the tracks of a transition join one tween node: {basic:#?}"
    );
    let curves: Vec<usize> = basic
        .iter()
        .filter_map(|line| line.split(' ').find_map(|word| word.strip_prefix("samples=")))
        .filter(|samples| !samples.is_empty())
        .map(|samples| samples.split(',').count())
        .collect();
    assert_eq!(
        curves,
        [33, 33, 33],
        "each timed write carries the easing curve sampled 33 times"
    );
    let staged = lines_of(&native, "staged");
    assert!(
        staged.iter().any(|line| line.contains("key=paused value=Bool(true)")),
        "a held transition holds its tween: {staged:#?}"
    );
    assert!(
        staged.iter().any(|line| line.contains("delay=Some(0.05)")),
        "{staged:#?}"
    );
    let instant = lines_of(&native, "instant");
    assert!(
        instant.iter().all(|line| line.contains("seconds=None")),
        "no duration is no animation: {instant:#?}"
    );
    let layout = lines_of(&native, "layout");
    assert!(
        layout.iter().filter(|line| line.contains("seconds=Some(0.3)")).count() >= 4,
        "a layout changed in a transition moves the windows with timed writes: {layout:#?}"
    );
    let style = lines_of(&native, "style_global");
    assert!(
        style
            .iter()
            .any(|line| line.contains("key=effects") && line.contains("kind: \"shadow\"")),
        "{style:#?}"
    );
    // The backdrop's blur and grades are kept in the style but drawn by no effect: the compositor has no backdrop blur.
    assert!(
        !style
            .iter()
            .any(|line| line.contains("key=effects") && line.contains("kind: \"blur\"")),
        "{style:#?}"
    );
    assert!(
        style
            .iter()
            .any(|line| line.contains("key=corner_radius value=Double(12.0)")),
        "{style:#?}"
    );
    let shader = lines_of(&native, "style_shader");
    assert!(
        shader
            .iter()
            .any(|line| line.contains("key=effects") && line.contains("kind: \"shader\"")),
        "a shader filter is written as a shader effect, by both libraries: {shader:#?}"
    );
    let scene = lines_of(&native, "scene");
    assert!(
        scene.iter().filter(|line| line.starts_with("new ")).count() == 3
            && scene.iter().filter(|line| line.starts_with("insert ")).count() == 3,
        "{scene:#?}"
    );
}
