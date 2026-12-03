//! The examples of `examples/README.md` that are scripts, run for real: `gnoblin ./shell.ts`, `./shell.js` and
//! `./shell.py` in a headless session, with a Wayland client that stays connected (one cargo test target, `modular`).
//!
//! Nothing here is linked into the test. The session is the shipped binary, which links `libgnoblin-core.so.1` and serves the
//! compositor role from it. The shell is a script the core's loader runs through the language runtime its extension names
//! (`libgnoblin-runtime-js.so`, `libgnoblin-runtime-python.so`, built into the harness's own target directory and found through
//! `GNOBLIN_RUNTIME_DIR`); the stock library and the Python package are read from the repository's `data/` trees, which stand for
//! an installed prefix's `share/gnoblin/`. What each test asserts is what the compositor's tree holds (read through observer
//! connections), what the process maps, and what it logs, so it is what a user of the session would see and not what the shell
//! believes.
//!
//! The binary finds the core through its run path (`$ORIGIN`), so the core must be staged beside it: `cargo xtask stage`, or a
//! workspace build.

#[path = "../support/mod.rs"]
mod support;

mod default_desktop;
mod desktop_windows;
mod document;
mod js_esm;
mod motion;
mod native_clients;
mod native_displays;
mod native_errors;
mod native_focus;
mod native_frame;
mod native_input;
mod native_menus;
mod native_model;
mod native_object;
mod native_objects;
mod native_options;
mod native_pointer;
mod native_policy;
mod native_root;
mod native_scene;
mod native_services;
mod native_settings;
mod native_shell_ui;
mod native_std;
mod native_std_root;
mod native_style;
mod native_ui;
mod native_workspaces;
mod no_std;
mod no_workspaces;
mod script_binding;
mod script_reload;
mod services_audio;
mod services_battery;
mod services_media;
mod services_notifications;
mod services_privacy;
mod shader_filter;
mod single_core;
mod std_layouts;
mod style_reload;
mod transition_reload;
mod ts_types;
mod workspace_reload;

use std::fs;
use std::path::{Path, PathBuf};

use support::native_shell::{Gnoblin, Start, screen_size, start_script};

/// The repository's root.
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the repository root")
}

/// A copy of the example `name` (a directory of `examples/`) in a directory of its own, so that a test that edits the shell, or a
/// session that watches its directory, never touches the repository.
pub fn copy_example(name: &str) -> tempfile::TempDir {
    let source = repo_root().join("examples").join(name);
    let dir = tempfile::tempdir().expect("a directory for the shell");
    for entry in fs::read_dir(&source).expect("the example's directory") {
        let path = entry.expect("an entry").path();
        if path.is_file() {
            fs::copy(&path, dir.path().join(path.file_name().expect("a file name"))).expect("the example's file");
        }
    }
    dir
}

/// Waits until the compositor serves and the core's loader has the script running (the line it logs when a shell serves in its
/// process).
#[track_caller]
pub fn serving(session: &mut Gnoblin) {
    session.wait_serving();
    session.wait_log("the script shell serves in process", |line| {
        line.contains("serves in process")
    });
}

/// Whether two numbers of a layout are the same to half a pixel.
pub fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.5
}

/// The size of the session's first screen.
pub fn screen_of(session: &Gnoblin) -> (f64, f64) {
    screen_size(&session.ipc())
}

/// Saves `text` as the file `path` the way an editor that saves atomically does: written under another name and renamed over the
/// file, so a reload reads the old file or the whole new one and never one that a write has emptied and not yet filled.
pub fn save(path: &Path, text: &str) {
    let staged = path.with_extension("part");
    fs::write(&staged, text).expect("the staged file");
    fs::rename(&staged, path).expect("the file replaced");
}

/// Saves a script shell's file again with a comment at its end (`#` for Python, `//` otherwise): the reload a save is.
pub fn save_again(path: &Path) {
    let mut text = fs::read_to_string(path).expect("the shell's file");
    let comment = if path.extension().is_some_and(|extension| extension == "py") {
        "#"
    } else {
        "//"
    };
    text.push_str(&format!("\n{comment} saved again\n"));
    save(path, &text);
}

/// A script shell `file` of the services example `example`, in a copy of its directory, started with `env` and serving.
pub fn services_script(example: &str, file: &str, env: &[(&str, &str)]) -> (tempfile::TempDir, Gnoblin) {
    let dir = copy_example(example);
    let mut session = start_script(Start::Compositor, &dir.path().join(file), env);
    serving(&mut session);
    (dir, session)
}

/// The text of the first line containing `marker` that the session logs after `reload` ran: what a new generation read first.
#[track_caller]
pub fn first_after(session: &mut Gnoblin, marker: &str, reload: impl FnOnce()) -> String {
    let logged = |session: &Gnoblin| session.log().iter().filter(|line| line.text.contains(marker)).count();
    let before = logged(session);
    reload();
    session.wait_for("the new generation logged its first line", |session| {
        logged(session) > before
    });
    session
        .log()
        .into_iter()
        .filter(|line| line.text.contains(marker))
        .nth(before)
        .expect("the new generation's line")
        .text
}

/// The files the process maps whose path says they are the runtime's private copy or the core: for the assertions about what a
/// script shell maps.
pub fn mapped(session: &Gnoblin) -> Vec<String> {
    session.mapped_files()
}

/// Whether `path` names a language runtime's copy (the loader opens a runtime from a unique copy of its library).
pub fn is_runtime_copy(path: &str) -> bool {
    path.contains("/gen-") && path.contains("runtime")
}
