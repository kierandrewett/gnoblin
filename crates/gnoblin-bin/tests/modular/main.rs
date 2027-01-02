//! The example plugins of `examples/README.md`, run for real in a headless session with a Wayland client that stays connected (one
//! cargo test target, `modular`).
//!
//! Nothing here is linked into the test. The session is the shipped binary, which links `libgnoblin-core.so.1` and serves the
//! compositor role from it, and loads the example's native plugin in its process. What each test asserts is what the compositor's tree
//! holds (read through observer connections), what the process maps, and what it logs, so it is what a user of the session would see and
//! not what the plugin believes.
//!
//! The binary finds the core through its run path (`$ORIGIN`), so the core must be staged beside it: `cargo xtask stage`, or a
//! workspace build.

#[path = "../support/mod.rs"]
mod support;

mod attached_modals;
mod blur_plugin;
mod blur_tagged_nodes;
mod bundled_clients;
mod bundled_plugins;
mod client_dnd;
mod default_desktop;
mod desktop_windows;
mod exported_keys;
mod fullscreen_cover;
mod idle;
mod input_devices;
mod launcher;
mod layer_rules;
mod maximise;
mod move_requests;
mod native_clients;
mod native_config;
mod native_displays;
mod native_errors;
mod native_focus;
mod native_input;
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
mod native_std;
mod native_std_root;
mod native_style;
mod native_workspaces;
mod no_workspaces;
mod output_profiles;
mod overview_motion;
mod pinned_frames;
mod plugin_hooks;
mod popups;
mod program_languages;
mod program_plugins;
mod reduced_motion;
mod request_drags;
mod resize_borders;
mod safe_areas;
mod safe_areas_outputs;
mod services_audio;
mod services_battery;
mod services_media;
mod services_notifications;
mod services_privacy;
mod shader_filter;
mod shortcuts;
mod signal_stop;
mod snap_motion;
mod stepped_sizes;
mod supersample_capture;
mod switcher_overview;
mod touchpad_gestures;
mod two_outputs;
mod visual_bell;
mod window_fades;
mod window_frames;
mod window_open;
mod window_remap;
mod window_rules;
mod x11_decorations;
mod x11_dialogs;
mod x11_move_requests;
mod x11_popups;
mod xdnd;

use std::fs;
use std::path::{Path, PathBuf};

use support::native_plugin::{Gnoblin, screen_size};

/// The repository's root.
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the repository root")
}

/// A copy of the example `name` (a directory of `examples/`) in a directory of its own, so that a test that edits the plugin, or a
/// session that watches its directory, never touches the repository.
pub fn copy_example(name: &str) -> tempfile::TempDir {
    let source = repo_root().join("examples").join(name);
    let dir = tempfile::tempdir().expect("a directory for the plugin");
    for entry in fs::read_dir(&source).expect("the example's directory") {
        let path = entry.expect("an entry").path();
        if path.is_file() {
            fs::copy(&path, dir.path().join(path.file_name().expect("a file name"))).expect("the example's file");
        }
    }
    dir
}

/// Waits until the compositor serves and the plugin host has the plugin running (the line it logs when a plugin starts).
#[track_caller]
pub fn serving(session: &mut Gnoblin) {
    session.wait_plugin_runs();
}

/// Whether two numbers of a layout are the same to half a pixel.
pub fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.5
}

/// The size of the session's first screen.
pub fn screen_of(session: &Gnoblin) -> (f64, f64) {
    screen_size(&session.ipc())
}
