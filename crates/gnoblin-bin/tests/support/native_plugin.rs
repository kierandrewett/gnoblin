//! A real `gnoblin` process that runs a native plugin in its compositor.
//!
//! Nothing here is linked into the test. The session is the shipped binary, which links `libgnoblin-core.so.1` and serves the
//! compositor role from it, started on a headless backend with its sockets in a temporary directory; the plugin is a `.so`
//! built from the workspace's own crates (the two examples and the fault fixture) and loaded by the compositor on its plugin
//! thread. The test reads what the session holds through observer connections to the tree, and what the process says through
//! its log, which each line of is stamped with the time the test read it, so a duration is measured from outside the plugin
//! thread, as design section 19 asks.
//!
//! The binary finds the core through its run path (`$ORIGIN`), so the core must be staged beside it: `cargo xtask stage`, or a
//! workspace build, which stages it (`crates/gnoblin-core-impl/build.rs`).
#![allow(dead_code)]

use std::fs;
use std::io::{self, BufRead as _, BufReader};
use std::os::fd::AsFd as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_pointer, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

/// The binary under test, built by cargo for this test.
pub const BIN: &str = env!("CARGO_BIN_EXE_gnoblin");

/// How long a test waits for a state before it fails. A passing run never waits this long.
pub const PATIENCE: Duration = Duration::from_secs(60);

/// How often a wait looks at the state again.
pub const POLL: Duration = Duration::from_millis(25);

/// How long a copy of the binary may stay busy before a test gives up on it.
const BUSY_PATIENCE: Duration = Duration::from_secs(10);

/// Runs a binary that was copied a moment ago, and tries again while the kernel says it is busy.
///
/// A test copies `gnoblin` into a private prefix and runs the copy at once. Its own descriptor for the copy is closed by then,
/// but the other threads of the test binary start processes too, and a child forked while the copy was open holds that
/// descriptor until it execs: the descriptor is close-on-exec, which acts at the exec and not before. The kernel refuses to exec
/// a file that any descriptor holds open for writing (`ETXTBSY`, "Text file busy"), so the start fails for the milliseconds the
/// other child needs to reach its exec, and the copy is fine after that. Go's `os/exec` and Cargo's own tests wait the same way.
///
/// The copy is private to the test, so nothing else writes to it and the wait ends. A copy still busy after [`BUSY_PATIENCE`]
/// has a writer that is not a forked child, and the error is returned for the test to report.
pub trait RunCopy {
    /// [`Command::spawn`], waiting while the binary is busy.
    fn spawn_copy(&mut self) -> io::Result<Child>;

    /// [`Command::output`], waiting while the binary is busy.
    fn output_copy(&mut self) -> io::Result<Output>;
}

impl RunCopy for Command {
    fn spawn_copy(&mut self) -> io::Result<Child> {
        while_busy(|| self.spawn())
    }

    fn output_copy(&mut self) -> io::Result<Output> {
        while_busy(|| self.output())
    }
}

/// Runs `attempt` until it does not fail with "Text file busy", or [`BUSY_PATIENCE`] has passed.
fn while_busy<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let deadline = Instant::now() + BUSY_PATIENCE;
    let mut wait = Duration::from_millis(1);
    loop {
        match attempt() {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy && Instant::now() < deadline => {
                std::thread::sleep(wait);
                wait = (wait * 2).min(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

// ---- the plugins -----------------------------------------------------------------------------------------------------

/// The native plugins the tests run, built once per test binary.
pub struct Plugins {
    /// Example 1: places windows in a cascade, starts a terminal on `Super+Return`, closes the focused window on `Super+q`.
    pub minimal: PathBuf,
    /// Example 8: tiles the windows master-and-stack; `Super+Return` starts a terminal.
    pub tiler: PathBuf,
    /// The fault fixture: misbehaves when its directory says so.
    pub fault: PathBuf,
    /// The smallest core-only plugin: it holds no tree, places nothing and loads no std, so what decides is the compositor's own.
    pub idle: PathBuf,
    /// Calls verbs of the compositor's `gnoblin` namespace and subscribes to the session's bell, saying what came back.
    pub verbs: PathBuf,
    /// Claims `Super+Return` in the plus form and starts a terminal on it.
    pub plus: PathBuf,
    /// Example 21: follows the windows through the object model of the core and logs what it is told.
    pub model: PathBuf,
    /// Example 23: the session services of the core: a program, an idle watch, a launch that times out, the session lock.
    pub services: PathBuf,
    /// Example 35: the members of the core's root object: timers, the build identity, `find`, `motion` and the compositor's settings.
    pub root: PathBuf,
    /// Writes `compositor.user_shaders` through the core's settings object and says what it read before and after.
    pub settings: PathBuf,
    /// Example 39: the code and target of a refused call: `already_exists`, `not_found`, and a bad argument that has no code.
    pub errors: PathBuf,
    /// Example 44: reads its own block of `config.kdl`, reports a wrong key at its line, hears an edit and calls an export.
    pub config: PathBuf,
    /// Example 28: key chords on the seat's input context of the core, in generation 1.
    pub input: PathBuf,
    /// Example 30: a pointer drag, a click and a swipe on the seat's input context of the core, in generation 1.
    pub pointer: PathBuf,
    /// Example 45: remaps keys with an input filter on the compositor thread; `key-remap::map FROM TO` changes its table.
    pub key_remap: PathBuf,
    /// Example 46: a hot corner from a hit test on the compositor thread.
    pub hot_corner: PathBuf,
    /// Example 47: a frame-time logger from a per-frame hook on the compositor thread.
    pub frame_time: PathBuf,
    /// Example 48: serves the protocol `example_counter_v1` from its XML.
    pub protocol: PathBuf,
    /// Example 48's client: `counter-client START [AMOUNT...]` prints each total the plugin sends.
    pub counter_client: PathBuf,
}

/// Builds the plugins into a target directory of their own, so this does not wait for the lock of the one the test run holds.
/// A plugin is the SDK and its own code, so this compiles little.
pub fn plugins() -> &'static Plugins {
    static PLUGINS: LazyLock<Result<Plugins, String>> = LazyLock::new(build_plugins);
    match &*PLUGINS {
        Ok(plugins) => plugins,
        Err(message) => panic!("cannot build the native plugins: {message}"),
    }
}

fn build_plugins() -> Result<Plugins, String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("native-plugins");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .current_dir(&root)
        .args(["build", "--locked", "--manifest-path"])
        .arg(root.join("Cargo.toml"))
        .args([
            "-p",
            "gnoblin-example-minimal-core-plugin",
            "-p",
            "gnoblin-example-no-workspaces",
            "-p",
            "gnoblin-fixture-plugin-fault",
            "-p",
            "gnoblin-fixture-plugin-min",
            "-p",
            "gnoblin-fixture-plugin-verbs",
            "-p",
            "gnoblin-fixture-plugin-plus",
            "-p",
            "gnoblin-example-native-model",
            "-p",
            "gnoblin-example-native-services",
            "-p",
            "gnoblin-example-native-input",
            "-p",
            "gnoblin-example-native-pointer",
            "-p",
            "gnoblin-example-native-root",
            "-p",
            "gnoblin-fixture-plugin-settings",
            "-p",
            "gnoblin-example-native-errors",
            "-p",
            "gnoblin-example-native-config",
            "-p",
            "gnoblin-example-native-key-remap",
            "-p",
            "gnoblin-example-native-hot-corner",
            "-p",
            "gnoblin-example-native-frame-time",
            "-p",
            "gnoblin-example-native-protocol",
            "-p",
            "gnoblin-example-native-protocol-client",
        ])
        .env("CARGO_TARGET_DIR", &target)
        .output()
        .map_err(|error| format!("cannot run cargo: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo build of the plugins failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let debug = target.join("debug");
    Ok(Plugins {
        minimal: debug.join("libminimal_core_plugin.so"),
        tiler: debug.join("libno_workspaces.so"),
        fault: debug.join("libfixture_plugin_fault.so"),
        idle: debug.join("libplugin_min.so"),
        verbs: debug.join("libplugin_verbs.so"),
        plus: debug.join("libplugin_plus.so"),
        model: debug.join("libnative_model.so"),
        services: debug.join("libnative_services.so"),
        input: debug.join("libnative_input.so"),
        pointer: debug.join("libnative_pointer.so"),
        root: debug.join("libnative_root.so"),
        settings: debug.join("libplugin_settings.so"),
        errors: debug.join("libnative_errors.so"),
        config: debug.join("libnative_config.so"),
        key_remap: debug.join("libnative_key_remap.so"),
        hot_corner: debug.join("libnative_hot_corner.so"),
        frame_time: debug.join("libnative_frame_time.so"),
        protocol: debug.join("libnative_protocol.so"),
        counter_client: debug.join("counter-client"),
    })
}

/// An example built twice from its one source, as generations 1 and 2 of a plugin that is rebuilt while it runs.
pub struct InputGenerations {
    /// As it is.
    pub v1: PathBuf,
    /// `GENERATION` edited to 2.
    pub v2: PathBuf,
}

/// Builds example 28 for a reload test. Built once per test binary.
pub fn input_generations() -> &'static InputGenerations {
    static BUILT: LazyLock<Result<InputGenerations, String>> =
        LazyLock::new(|| build_generations("28-native-input", "native_input"));
    match &*BUILT {
        Ok(built) => built,
        Err(message) => panic!("cannot build example 28: {message}"),
    }
}

/// Builds example 30 for a reload test. Built once per test binary.
pub fn pointer_generations() -> &'static InputGenerations {
    static BUILT: LazyLock<Result<InputGenerations, String>> =
        LazyLock::new(|| build_generations("30-native-pointer", "native_pointer"));
    match &*BUILT {
        Ok(built) => built,
        Err(message) => panic!("cannot build example 30: {message}"),
    }
}

/// The per-process scratch directory `{prefix}-{pid}` under the target's temporary space, empty.
///
/// The plugins built there are loaded by sessions for as long as the test process lives, and a static cannot run a destructor
/// when the process ends, so the directory is not removed at exit. Each process removes what earlier ones left instead: every
/// `{prefix}-{pid}` whose process is gone. A directory is only ever removed once its owner has ended, so parallel test
/// processes (each with its own pid) never touch each other's, and repeated runs leave at most the last run's directory.
fn scratch_dir(prefix: &str) -> PathBuf {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let own = std::process::id();
    if let Ok(entries) = fs::read_dir(&base) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(pid) = name
                .to_str()
                .and_then(|name| name.strip_prefix(prefix))
                .and_then(|rest| rest.strip_prefix('-'))
                .and_then(|pid| pid.parse::<u32>().ok())
            else {
                continue;
            };
            if pid == own || !Path::new(&format!("/proc/{pid}")).exists() {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
    base.join(format!("{prefix}-{own}"))
}

/// Builds the example `directory` (its library is `lib`) as generation 1, and again with `GENERATION` edited to 2.
fn build_generations(directory: &str, lib: &str) -> Result<InputGenerations, String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let scratch = scratch_dir(lib);
    let project = scratch.join("project");
    fs::create_dir_all(project.join("src")).map_err(|error| error.to_string())?;
    let source =
        fs::read_to_string(root.join(format!("examples/{directory}/src/lib.rs"))).map_err(|error| error.to_string())?;
    fs::write(
        project.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{lib}-project\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n\n\
             [lib]\nname = \"{lib}\"\ncrate-type = [\"cdylib\"]\n\n\
             [dependencies]\ngnoblin = {{ path = \"{}\", default-features = false }}\n\n[workspace]\n",
            root.join("crates/gnoblin").display()
        ),
    )
    .map_err(|error| error.to_string())?;
    fs::copy(root.join("Cargo.lock"), project.join("Cargo.lock")).map_err(|error| error.to_string())?;
    // The plugins' own target directory: the SDK is compiled once for all of them.
    let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("native-plugins");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let out = scratch.join("out");
    fs::create_dir_all(&out).map_err(|error| error.to_string())?;
    let build = |name: &str, edited: &str| -> Result<PathBuf, String> {
        // Cargo compares modification times, so let a second pass between two writes of the one file.
        std::thread::sleep(Duration::from_millis(1100));
        fs::write(project.join("src/lib.rs"), edited).map_err(|error| error.to_string())?;
        let output = Command::new(&cargo)
            .current_dir(&project)
            .args(["build", "--offline"])
            .env("CARGO_TARGET_DIR", &target)
            .output()
            .map_err(|error| format!("cannot run cargo: {error}"))?;
        if !output.status.success() {
            return Err(format!("{name}: {}", String::from_utf8_lossy(&output.stderr)));
        }
        let built = out.join(format!("{name}.so"));
        fs::copy(target.join(format!("debug/lib{lib}.so")), &built).map_err(|error| error.to_string())?;
        Ok(built)
    };
    let v1 = build("v1", &source)?;
    let v2_source = source.replace("const GENERATION: u32 = 1;", "const GENERATION: u32 = 2;");
    if v2_source == source {
        return Err(format!(
            "example {directory} no longer has the constant this test edits"
        ));
    }
    let v2 = build("v2", &v2_source)?;
    Ok(InputGenerations { v1, v2 })
}

// ---- the examples that link std ----------------------------------------------------------------------------------------

/// The native examples that use `gnoblin-std`: each needs `libgnoblin-std.so.1` where the loader finds it, so a session runs
/// with the staged libraries' directory on `LD_LIBRARY_PATH` (see [`staged_library_path`]).
pub struct StdPlugins {
    /// Example 2: one floating workspace per output, chords that walk the workspaces.
    pub prelude: PathBuf,
    /// Example 6: a `Layout` written in Rust, equal columns.
    pub layout: PathBuf,
    /// Example 9: logs the libraries its process maps and the ABIs it was built for and finds installed.
    pub linked: PathBuf,
    /// Example 19: a custom shader on the style of every window; `<Super>w` logs the style warnings of the windows.
    pub shader_tint: PathBuf,
    /// Example 20: the typed object API of std: an output profile made, edited and listed, its profiles heard, and a focus decision;
    /// `<Super>e` moves it out of the profiles and back.
    pub object: PathBuf,
    /// Example 24: a view and a camera placed in the scene; the placement is read back and logged.
    pub scene: PathBuf,
    /// Example 25: a style on every window, and a transition the plugin aborts; the library's rollback is read back and logged.
    pub style: PathBuf,
    /// Example 26: a workspace with the library's layout, then one of the plugin's own, then the library's again with its divider moved.
    pub objects: PathBuf,
    /// Example 34: two workspaces, a layout for each of the library's kinds and one of the plugin's own, and a divider dragged with a pointer.
    pub workspaces: PathBuf,
    /// Example 32: the window policy: focus, the requests of windows, the keyboard move and resize, the drags and the workspace slide.
    pub policy: PathBuf,
    /// Example 33: output profiles, displays and viewports: the displays listed, a profile applied, a display added and removed.
    pub displays: PathBuf,
    /// Example 36: a window passed as the core's `Client` to the frame, the window menu and a workspace of std.
    pub clients: PathBuf,
    /// Example 37: the members the std library adds to the core's root: workspaces, displays, scene, gestures, `requestTransition` and the
    /// output profiles.
    pub std_root: PathBuf,
    /// Example 38: workspaces and output profiles made with the options record of their constructors.
    pub options: PathBuf,
    /// The fixture whose own bar reserves the room its block of `config.kdl` names along the edges of every output.
    pub reserve: PathBuf,
    /// The fixture that makes nodes asking for the blur behind them by tag.
    pub glass: PathBuf,
    /// The fixture that draws a bar over every window, pinned to the window's width and painted for it.
    pub pinned: PathBuf,
    /// The fixture whose keys tile the focused window to a share of its work area (`client_state.snap_to_region`).
    pub snapper: PathBuf,
}

/// Builds the std examples into the plugins' target directory. Built once per test binary.
pub fn std_plugins() -> &'static StdPlugins {
    static PLUGINS: LazyLock<Result<StdPlugins, String>> = LazyLock::new(build_std_plugins);
    match &*PLUGINS {
        Ok(plugins) => plugins,
        Err(message) => panic!("cannot build the std examples: {message}"),
    }
}

fn build_std_plugins() -> Result<StdPlugins, String> {
    let root = repo_root();
    let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("native-plugins");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .current_dir(&root)
        .args(["build", "--locked", "--manifest-path"])
        .arg(root.join("Cargo.toml"))
        .args([
            "-p",
            "gnoblin-example-std-prelude",
            "-p",
            "gnoblin-example-rust-layout",
            "-p",
            "gnoblin-example-native-linked",
            "-p",
            "gnoblin-example-shader-tint",
            "-p",
            "gnoblin-example-native-object",
            "-p",
            "gnoblin-example-native-scene",
            "-p",
            "gnoblin-example-native-style",
            "-p",
            "gnoblin-example-native-objects",
            "-p",
            "gnoblin-example-native-workspaces",
            "-p",
            "gnoblin-example-native-policy",
            "-p",
            "gnoblin-example-native-displays",
            "-p",
            "gnoblin-example-native-clients",
            "-p",
            "gnoblin-example-native-std-root",
            "-p",
            "gnoblin-example-native-options",
            "-p",
            "gnoblin-fixture-plugin-reserve",
            "-p",
            "gnoblin-fixture-plugin-glass",
            "-p",
            "gnoblin-fixture-plugin-pinned",
            "-p",
            "gnoblin-fixture-plugin-snapper",
        ])
        .env("CARGO_TARGET_DIR", &target)
        .output()
        .map_err(|error| format!("cannot run cargo: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo build of the std examples failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let debug = target.join("debug");
    Ok(StdPlugins {
        prelude: debug.join("libstd_prelude.so"),
        layout: debug.join("librust_layout.so"),
        linked: debug.join("libnative_linked.so"),
        shader_tint: debug.join("libshader_tint.so"),
        object: debug.join("libnative_object.so"),
        scene: debug.join("libnative_scene.so"),
        style: debug.join("libnative_style.so"),
        objects: debug.join("libnative_objects.so"),
        workspaces: debug.join("libnative_workspaces.so"),
        policy: debug.join("libnative_policy.so"),
        displays: debug.join("libnative_displays.so"),
        clients: debug.join("libnative_clients.so"),
        std_root: debug.join("libnative_std_root.so"),
        options: debug.join("libnative_options.so"),
        reserve: debug.join("libplugin_reserve.so"),
        glass: debug.join("libplugin_glass.so"),
        pinned: debug.join("libplugin_pinned.so"),
        snapper: debug.join("libplugin_snapper.so"),
    })
}

/// The Rust plugins of the services library's examples (the core and the services library, no std).
pub struct ServicesPlugins {
    /// Example 40: the battery.
    pub battery: PathBuf,
    /// Example 41: volume keys and the audio and privacy indicators.
    pub audio: PathBuf,
    /// Example 42: media keys and the now-playing line.
    pub media: PathBuf,
    /// Example 43: the notification daemon's plugin side.
    pub notifications: PathBuf,
}

/// The services examples' Rust plugins, built into the plugins' target directory once per test binary.
pub fn services_plugins() -> &'static ServicesPlugins {
    static PLUGINS: LazyLock<Result<ServicesPlugins, String>> = LazyLock::new(|| {
        let root = repo_root();
        let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("native-plugins");
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let output = Command::new(cargo)
            .current_dir(&root)
            .args(["build", "--locked", "--manifest-path"])
            .arg(root.join("Cargo.toml"))
            .args([
                "-p",
                "gnoblin-example-services-battery",
                "-p",
                "gnoblin-example-services-audio",
                "-p",
                "gnoblin-example-services-media",
                "-p",
                "gnoblin-example-services-notifications",
            ])
            .env("CARGO_TARGET_DIR", &target)
            .output()
            .map_err(|error| format!("cannot run cargo: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "cargo build of examples 40, 41, 42 and 43 failed:\n{}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        Ok(ServicesPlugins {
            battery: target.join("debug/libservices_battery.so"),
            audio: target.join("debug/libservices_audio.so"),
            media: target.join("debug/libservices_media.so"),
            notifications: target.join("debug/libservices_notifications.so"),
        })
    });
    match &*PLUGINS {
        Ok(plugins) => plugins,
        Err(message) => panic!("{message}"),
    }
}

/// The program plugins the tests run: binaries the compositor starts, each built in a workspace of its own (the SDK's `program`
/// feature would switch a native plugin built beside it to the bridge).
pub struct ProgramPlugins {
    /// Example 49: binds a key that lines the windows up, exports `program-rust::count` and reads its block.
    pub example: PathBuf,
    /// The tests' program (`tests/program-fixture`): exports `fixture::ping`; `mode "hang"` and `mode "refused"`.
    pub fixture: PathBuf,
}

/// The program plugins, built into a target directory of their own once per test binary.
pub fn program_plugins() -> &'static ProgramPlugins {
    static PROGRAMS: LazyLock<Result<ProgramPlugins, String>> = LazyLock::new(|| {
        let root = repo_root();
        let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("program-plugins");
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        for manifest in [
            "examples/49-program-rust/Cargo.toml",
            "crates/gnoblin-bin/tests/program-fixture/Cargo.toml",
        ] {
            let output = Command::new(&cargo)
                .current_dir(&root)
                .args(["build", "--locked", "--offline", "--manifest-path"])
                .arg(root.join(manifest))
                .env("CARGO_TARGET_DIR", &target)
                .output()
                .map_err(|error| format!("cannot run cargo: {error}"))?;
            if !output.status.success() {
                return Err(format!(
                    "cargo build of {manifest} failed:\n{}",
                    String::from_utf8_lossy(&output.stderr)
                ));
            }
        }
        Ok(ProgramPlugins {
            example: target.join("debug/program-rust"),
            fixture: target.join("debug/program-fixture"),
        })
    });
    match &*PROGRAMS {
        Ok(programs) => programs,
        Err(message) => panic!("cannot build the program plugins: {message}"),
    }
}

/// The directory of the staged libraries (`cargo xtask stage` puts `libgnoblin-core.so.1` and `libgnoblin-std.so.1` beside the
/// binary): what a std plugin needs on `LD_LIBRARY_PATH`, because a plugin records no run path.
pub fn staged_library_path() -> String {
    let directory = Path::new(BIN).parent().expect("the binary's directory");
    assert!(
        directory.join("libgnoblin-std.so.1").exists(),
        "{} has no libgnoblin-std.so.1: run `cargo xtask stage` before the suites that run a std plugin",
        directory.display()
    );
    directory.display().to_string()
}

// ---- example 10, built as a developer builds it -----------------------------------------------------------------------

/// Example 10 (`examples/10-hot-reload`) as the libraries a reload test swaps in. One source, edited and rebuilt in a project of
/// its own, exactly as an edit-and-rebuild loop does.
pub struct Hot {
    /// As it is: `VERSION` 1, a 40 pixel cascade, a toast it makes and does not keep.
    pub v1: PathBuf,
    /// The two constants edited: `VERSION` 2 and an 80 pixel cascade.
    pub v2: PathBuf,
    /// A replacement whose `init` returns an error after it has registered a listener.
    pub bad: PathBuf,
    /// A replacement whose `init` panics.
    pub panics: PathBuf,
    /// A replacement whose `init` touches a thread-local that needs `Drop` on the plugin thread: glibc keeps its library mapped
    /// after `dlclose` for as long as that thread runs.
    pub pinned: PathBuf,
    /// A replacement whose `init` starts a thread that never ends.
    pub lingering: PathBuf,
}

/// Builds example 10 four times from its one source. Built once per test binary.
pub fn hot() -> &'static Hot {
    static HOT: LazyLock<Result<Hot, String>> = LazyLock::new(build_hot);
    match &*HOT {
        Ok(hot) => hot,
        Err(message) => panic!("cannot build example 10: {message}"),
    }
}

fn build_hot() -> Result<Hot, String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let scratch = scratch_dir("hot");
    let project = scratch.join("project");
    fs::create_dir_all(project.join("src")).map_err(|error| error.to_string())?;
    let source =
        fs::read_to_string(root.join("examples/10-hot-reload/src/lib.rs")).map_err(|error| error.to_string())?;
    fs::write(
        project.join("Cargo.toml"),
        format!(
            "[package]\nname = \"hot-reload-project\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n\n\
             [lib]\nname = \"hot_reload\"\ncrate-type = [\"cdylib\"]\n\n\
             [dependencies]\ngnoblin = {{ path = \"{}\", default-features = false }}\n\n[workspace]\n",
            root.join("crates/gnoblin").display()
        ),
    )
    .map_err(|error| error.to_string())?;
    fs::copy(root.join("Cargo.lock"), project.join("Cargo.lock")).map_err(|error| error.to_string())?;
    // The plugins' own target directory: the SDK is compiled once for all of them.
    let target = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("native-plugins");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let out = scratch.join("out");
    fs::create_dir_all(&out).map_err(|error| error.to_string())?;

    let build = |name: &str, edited: &str| -> Result<PathBuf, String> {
        // Cargo compares modification times, so let a second pass between two writes of the one file.
        std::thread::sleep(Duration::from_millis(1100));
        fs::write(project.join("src/lib.rs"), edited).map_err(|error| error.to_string())?;
        let output = Command::new(&cargo)
            .current_dir(&project)
            .args(["build", "--offline"])
            .env("CARGO_TARGET_DIR", &target)
            .output()
            .map_err(|error| format!("cannot run cargo: {error}"))?;
        if !output.status.success() {
            return Err(format!("{name}: {}", String::from_utf8_lossy(&output.stderr)));
        }
        let built = out.join(format!("{name}.so"));
        fs::copy(target.join("debug/libhot_reload.so"), &built).map_err(|error| error.to_string())?;
        Ok(built)
    };
    let v1 = build("v1", &source)?;
    let v2_source = source
        .replace("const VERSION: u32 = 1;", "const VERSION: u32 = 2;")
        .replace("const STEP: f64 = 40.0;", "const STEP: f64 = 80.0;");
    if v2_source == source {
        return Err("example 10 no longer has the two constants this test edits".to_owned());
    }
    let v2 = build("v2", &v2_source)?;
    // The line after which the entry function has the host layer's handle in `g`.
    let entry = "    let g = root.host();\n";
    if source.matches(entry).count() != 1 {
        return Err("example 10's entry function changed shape".to_owned());
    }
    // Registers a listener first, as a real replacement would, and then fails: nothing of it may be left behind.
    let bad_source = v2_source.replace(
        entry,
        &format!("{entry}    g.bind(\"Super+x\", |_| {{}})?;\n    g.adopt_node(\"no-such-class\", \"x\")?;\n"),
    );
    let bad = build("bad", &bad_source)?;
    let panic_source = v2_source.replace(
        entry,
        &format!("{entry}    panic!(\"simulated panic in init (example 18)\");\n"),
    );
    let panics = build("panics", &panic_source)?;
    let pinned_source = v2_source.replace(
        entry,
        &format!(
            "{entry}    thread_local! {{ static PIN: std::cell::RefCell<Vec<u8>> = const {{ std::cell::RefCell::new(Vec::new()) }}; }}\n    \
             PIN.with(|pin| pin.borrow_mut().push(1));\n"
        ),
    );
    let pinned = build("pinned", &pinned_source)?;
    let lingering_source = v2_source.replace(
        entry,
        &format!(
            "{entry}    std::thread::spawn(|| loop {{ std::thread::sleep(std::time::Duration::from_secs(1)); }});\n"
        ),
    );
    let lingering = build("lingering", &lingering_source)?;
    Ok(Hot {
        v1,
        v2,
        bad,
        panics,
        pinned,
        lingering,
    })
}

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the repository root")
}

// ---- the process -----------------------------------------------------------------------------------------------------

/// One line the process wrote, and when this test read it.
#[derive(Clone, Debug)]
pub struct Line {
    pub at: Instant,
    pub text: String,
}

/// What a session is started as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// `gnoblin --role compositor`: the compositor alone, with the plugin (a block in the home's `config.kdl`) in its process.
    Compositor,
    /// `gnoblin`: the guardian, which starts the compositor and the other children; the plugin is a block in `config.kdl`.
    Guardian,
}

/// A private message bus for a guardian session, killed on drop (as `tests/guardian.rs` does).
struct Bus {
    child: Child,
    address: String,
}

impl Bus {
    fn start() -> Bus {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("dbus-daemon is required by the guardian tests");
        let stdout = child.stdout.take().expect("stdout is piped");
        let address = BufReader::new(stdout)
            .lines()
            .map_while(Result::ok)
            .find(|line| line.starts_with("unix:"))
            .expect("dbus-daemon prints the address of its bus");
        Bus { child, address }
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The private directory a session runs in, and the places plugin lookup looks in, all under it so a test never reads the
/// developer's own.
///
/// ```text
/// <root>/config   $XDG_CONFIG_HOME   (the `gnoblin` directory is `config/gnoblin`; the user's plugins `config/gnoblin/plugins`)
/// <root>/data     $XDG_DATA_HOME     (installed plugins: `data/gnoblin/plugins`)
/// <root>/share    $XDG_DATA_DIRS     (installed plugins too: `share/gnoblin/plugins`)
/// <root>/home     $HOME
/// <root>/fixture  $GNOBLIN_FIXTURE_DIR
/// <root>/bin      a stand-in terminal, first on the PATH
/// ```
pub struct Home {
    directory: tempfile::TempDir,
}

impl Home {
    pub fn new() -> Self {
        // Canonical, so the paths a test expects are the paths the launcher prints.
        let directory = tempfile::Builder::new()
            .prefix("gnoblin-home-")
            .tempdir_in(fs::canonicalize(std::env::temp_dir()).expect("the temporary directory resolves"))
            .expect("a temporary directory");
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700)).expect("the directory mode");
        for name in ["fixture", "bin", "config", "data", "share", "home"] {
            fs::create_dir(directory.path().join(name)).expect("a session directory");
        }
        Self { directory }
    }

    pub fn root(&self) -> &Path {
        self.directory.path()
    }

    /// `$XDG_CONFIG_HOME/gnoblin`.
    pub fn config(&self) -> PathBuf {
        self.root().join("config/gnoblin")
    }

    /// `$XDG_CONFIG_HOME/gnoblin/plugins`: the user's own plugins, searched first.
    pub fn user_plugins(&self) -> PathBuf {
        self.root().join("config/gnoblin/plugins")
    }

    /// `$XDG_DATA_HOME/gnoblin/plugins`: installed plugins, searched after the user's.
    pub fn installed_plugins(&self) -> PathBuf {
        self.root().join("data/gnoblin/plugins")
    }

    /// The one `$XDG_DATA_DIRS` entry's `gnoblin/plugins`: installed plugins, searched after `$XDG_DATA_HOME`'s.
    pub fn system_plugins(&self) -> PathBuf {
        self.root().join("share/gnoblin/plugins")
    }

    /// Writes `text` to `relative` under the root, making the directories, and returns the path.
    pub fn write(&self, relative: &str, text: &str) -> PathBuf {
        let path = self.root().join(relative);
        fs::create_dir_all(path.parent().expect("a parent")).expect("the directories");
        fs::write(&path, text).expect("the file");
        path
    }

    /// Copies `from` to `relative` under the root and returns the path.
    pub fn copy(&self, from: &Path, relative: &str) -> PathBuf {
        let path = self.root().join(relative);
        fs::create_dir_all(path.parent().expect("a parent")).expect("the directories");
        fs::copy(from, &path).expect("the copy");
        path
    }

    /// The environment every `gnoblin` of this home runs under: the places it looks in are the home's, the backend is
    /// headless however the machine is set up, and nothing of the developer's plugin choice reaches it.
    pub fn environment(&self) -> Vec<(&'static str, PathBuf)> {
        let root = self.root();
        vec![
            ("XDG_RUNTIME_DIR", root.to_path_buf()),
            ("XDG_STATE_HOME", root.join("state")),
            ("XDG_CONFIG_HOME", root.join("config")),
            ("XDG_DATA_HOME", root.join("data")),
            ("XDG_DATA_DIRS", root.join("share")),
            ("XDG_CACHE_HOME", root.join("cache")),
            ("HOME", root.join("home")),
            ("GNOBLIN_IPC_SOCKET", root.join("ipc.sock")),
            ("GNOBLIN_FIXTURE_DIR", root.join("fixture")),
        ]
    }

    /// A `gnoblin` command for this home, ready to run to completion for its exit code and text (a refused start). Not a
    /// session: nothing waits for it to serve.
    pub fn command(&self, binary: &Path) -> Command {
        let mut command = Command::new(binary);
        for (key, value) in self.environment() {
            command.env(key, value);
        }
        command
            .env("GNOBLIN_BACKEND", "headless")
            .env("GNOBLIN_LOG", "info")
            .env("GNOBLIN_LOG_FORMAT", "plain")
            .env_remove("WAYLAND_DISPLAY")
            // The session's configuration is the home's `config.kdl`, or the `--config` a test gives: never one an outer
            // session handed to whatever runs the tests.
            .env_remove(gnoblin_config::CONFIG_VARIABLE)
            .env_remove("LD_LIBRARY_PATH")
            .stdin(Stdio::null());
        command
    }
}

impl Default for Home {
    fn default() -> Self {
        Self::new()
    }
}

/// An installed layout of the launcher in a private prefix: `<prefix>/bin/gnoblin` (a copy of the one under test), the core, std
/// and services libraries linked in `<prefix>/lib`, and the bundled plugin directory `lib/gnoblin/plugins`, empty until
/// [`Prefix::install_bundled`].
///
/// The plugin host loads the bundled plugins only from the installed layout beside the core it runs with. The build tree's `gnoblin`
/// has none there, so [`Gnoblin::launch`] runs it as it is, and a test of the bundled plugins installs them in a prefix.
pub struct Prefix {
    directory: tempfile::TempDir,
}

/// Lays out a prefix at `root` (see [`Prefix`]) and returns its launcher.
fn lay_out(root: &Path) -> PathBuf {
    fs::create_dir_all(root.join("bin")).expect("bin");
    fs::create_dir_all(root.join("lib/gnoblin/plugins")).expect("lib/gnoblin/plugins");
    let built = Path::new(BIN).parent().expect("the binary's directory");
    if !root.join("bin/gnoblin").exists() {
        fs::copy(BIN, root.join("bin/gnoblin")).expect("a copy of the binary");
    }
    // The libraries are found beside the core, as an install has them: the session needs no `LD_LIBRARY_PATH`, which would find
    // the build tree's core (with no bundled plugin beside it) before the prefix's.
    // A home that runs a second session keeps the layout of the first.
    for library in [
        "libgnoblin-core.so.1",
        "libgnoblin-std.so.1",
        "libgnoblin-services.so.1",
    ] {
        let link = root.join("lib").join(library);
        if fs::symlink_metadata(&link).is_err() {
            std::os::unix::fs::symlink(built.join(library), &link)
                .expect("the library, linked: `cargo xtask stage` puts it beside the binary");
        }
    }
    root.join("bin/gnoblin")
}

impl Prefix {
    pub fn new() -> Self {
        let directory = tempfile::Builder::new()
            .prefix("gnoblin-prefix-")
            .tempdir_in(fs::canonicalize(std::env::temp_dir()).expect("the temporary directory resolves"))
            .expect("a temporary directory");
        lay_out(directory.path());
        Self { directory }
    }

    pub fn root(&self) -> &Path {
        self.directory.path()
    }

    /// The installed launcher.
    pub fn binary(&self) -> PathBuf {
        self.root().join("bin/gnoblin")
    }

    /// `<prefix>/lib/gnoblin/plugins`: the bundled plugins of this prefix's core.
    pub fn module_dir(&self) -> PathBuf {
        self.root().join("lib/gnoblin/plugins")
    }

    /// Installs every bundled plugin (`gnoblin_kdl::BUNDLED`) in [`Prefix::module_dir`] under the name Cargo gives it, as
    /// `cargo xtask dist` does, from beside the binary where `cargo xtask stage` built them. Returns their paths, in bundled order.
    pub fn install_bundled(&self) -> Vec<PathBuf> {
        let built = Path::new(BIN).parent().expect("the binary's directory");
        gnoblin_kdl::BUNDLED
            .iter()
            .map(|name| {
                let file = format!("lib{}.so", name.replace('-', "_"));
                assert!(
                    built.join(&file).is_file(),
                    "{} is missing: `cargo xtask stage` builds the bundled plugins",
                    built.join(&file).display()
                );
                self.install(&built.join(&file), &self.module_dir(), &file)
            })
            .collect()
    }

    /// Installs `from` under `directory` as `name`.
    pub fn install(&self, from: &Path, directory: &Path, name: &str) -> PathBuf {
        fs::create_dir_all(directory).expect("the install directory");
        let path = directory.join(name);
        fs::copy(from, &path).expect("the installed file");
        path
    }
}

impl Default for Prefix {
    fn default() -> Self {
        Self::new()
    }
}

/// How a session is started.
#[derive(Clone, Debug, Default)]
pub struct Launch {
    /// The launcher to run; the one under test when unset.
    pub binary: Option<PathBuf>,
    /// Its arguments.
    pub args: Vec<std::ffi::OsString>,
    /// Whether it is the guardian (it needs a private bus and the fast numbers).
    pub guardian: bool,
    /// More environment.
    pub env: Vec<(String, String)>,
    /// Files (and what is in them) in the fixture directory before the plugin loads.
    pub prepared: Vec<(String, String)>,
    /// Plugin blocks added to the home's `config.kdl` before the session starts, in order.
    pub plugins: Vec<PluginBlock>,
    /// The working directory, when it is not the test's (a relative `--config` is resolved against it).
    pub current_dir: Option<PathBuf>,
    /// Whether a guardian runs with its shipped stop grace and restart ladders rather than the fast test numbers.
    pub shipped_numbers: bool,
}

impl Launch {
    pub fn guardian(args: &[&str]) -> Self {
        Self {
            args: args.iter().map(std::ffi::OsString::from).collect(),
            guardian: true,
            ..Self::default()
        }
    }

    pub fn compositor(args: &[&str]) -> Self {
        let mut launch = Self::guardian(args);
        launch.guardian = false;
        launch
            .args
            .splice(0..0, ["--role", "compositor"].map(std::ffi::OsString::from));
        launch
    }

    #[must_use]
    pub fn with_binary(mut self, binary: PathBuf) -> Self {
        self.binary = Some(binary);
        self
    }

    #[must_use]
    pub fn with_arg(mut self, arg: impl Into<std::ffi::OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Adds a block for the plugin file `plugin` to the home's `config.kdl`, named after the file (`libminimal.so` is `minimal`),
    /// with its `path`. The file is watched, as every enabled plugin's is: a rebuild of it reloads the plugin.
    #[must_use]
    pub fn with_plugin(mut self, plugin: impl AsRef<Path>) -> Self {
        self.plugins.push(PluginBlock::new(plugin.as_ref()));
        self
    }

    #[must_use]
    pub fn with_current_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.current_dir = Some(dir.into());
        self
    }

    /// Runs the guardian with its shipped numbers, for a test of how long a stop may take.
    #[must_use]
    pub fn with_shipped_numbers(mut self) -> Self {
        self.shipped_numbers = true;
        self
    }

    #[must_use]
    pub fn with_env(mut self, key: &str, value: &str) -> Self {
        self.env.push((key.to_owned(), value.to_owned()));
        self
    }
}

/// One plugin's block in `config.kdl`: `name { path "..." }`.
#[derive(Clone, Debug)]
pub struct PluginBlock {
    /// The plugin's name: its file's, without `lib` and the extension.
    pub name: String,
    /// The plugin file.
    pub path: PathBuf,
}

impl PluginBlock {
    /// The block of the plugin file `path`, named after the file.
    pub fn new(path: &Path) -> Self {
        Self {
            name: plugin_name(path),
            path: path.to_path_buf(),
        }
    }

    /// The block as `config.kdl` text.
    pub fn kdl(&self) -> String {
        plugin_block(&self.name, &self.path)
    }
}

/// The name a plugin file is given in the tests: the file's, without `lib` and the extension (`libplugin_min.so` is
/// `plugin_min`).
pub fn plugin_name(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().trim_start_matches("lib").to_owned())
        .unwrap_or_default()
}

/// The `config.kdl` block of the plugin `name` at `path`: `name { path "..." }`.
pub fn plugin_block(name: &str, path: &Path) -> String {
    let quoted = path.display().to_string().replace('\\', "\\\\").replace('"', "\\\"");
    format!("{name} {{\n    path \"{quoted}\"\n}}\n")
}

/// A running `gnoblin`, its log and the directories it owns. Killed on drop.
pub struct Gnoblin {
    child: Option<Child>,
    home: Option<Home>,
    fixture: PathBuf,
    lines: Arc<Mutex<Vec<Line>>>,
    bus: Option<Bus>,
}

impl Gnoblin {
    /// Starts `gnoblin` with `plugin` as `start` says. `extra` is added to the environment, and `prepared` names files (and what
    /// is in them) that are in the fixture directory before the plugin loads, for a command it must find at its start.
    pub fn start(start: Start, plugin: &Path, extra: &[(&str, &str)], prepared: &[(&str, &str)]) -> Self {
        let mut launch = match start {
            Start::Compositor => Launch::compositor(&[]),
            Start::Guardian => Launch::guardian(&[]),
        };
        launch.plugins.push(PluginBlock::new(plugin));
        launch.env = extra
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        launch.prepared = prepared
            .iter()
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
            .collect();
        Self::launch(Home::new(), launch)
    }

    /// Starts `gnoblin` as `launch` says, in `home`.
    pub fn launch(home: Home, launch: Launch) -> Self {
        let fixture = home.root().join("fixture");
        for (name, text) in &launch.prepared {
            fs::write(fixture.join(name), text).expect("a prepared command");
        }
        // A stand-in terminal: the plugins start `foot`, and the test finds out that they did.
        let foot = home.root().join("bin/foot");
        fs::write(&foot, "#!/bin/sh\n: > \"$GNOBLIN_FIXTURE_DIR/terminal\"\n").expect("the stand-in terminal");
        fs::set_permissions(&foot, fs::Permissions::from_mode(0o755)).expect("the stand-in's mode");
        let path = format!(
            "{}:{}",
            home.root().join("bin").display(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned())
        );
        let binary = launch.binary.clone().unwrap_or_else(|| PathBuf::from(BIN));
        let mut command = home.command(&binary);
        command.args(&launch.args);
        if let Some(dir) = &launch.current_dir {
            command.current_dir(dir);
        }
        // The plugins are blocks of `config.kdl`, after whatever the test wrote there.
        if !launch.plugins.is_empty() {
            let config = home.config().join("config.kdl");
            let mut text = fs::read_to_string(&config).unwrap_or_default();
            for block in &launch.plugins {
                text.push_str(&block.kdl());
            }
            fs::create_dir_all(home.config()).expect("the config directory");
            fs::write(&config, text).expect("config.kdl with the plugin blocks");
        }
        let bus = launch.guardian.then(Bus::start);
        command.env("PATH", path).stdout(Stdio::piped()).stderr(Stdio::piped());
        if let Some(bus) = &bus {
            command.env("DBUS_SESSION_BUS_ADDRESS", &bus.address);
            if !launch.shipped_numbers {
                command.env("GNOBLIN_TEST_FAST", "1");
            }
        }
        for (key, value) in &launch.env {
            command.env(key, value);
        }
        let mut child = command.spawn_copy().expect("gnoblin starts");
        let lines: Arc<Mutex<Vec<Line>>> = Arc::default();
        for stream in [
            child
                .stdout
                .take()
                .map(|out| Box::new(out) as Box<dyn std::io::Read + Send>),
            child
                .stderr
                .take()
                .map(|err| Box::new(err) as Box<dyn std::io::Read + Send>),
        ]
        .into_iter()
        .flatten()
        {
            let lines = Arc::clone(&lines);
            std::thread::Builder::new()
                .name("gnoblin-log".to_owned())
                .spawn(move || {
                    for text in BufReader::new(stream).lines().map_while(Result::ok) {
                        lines
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push(Line {
                                at: Instant::now(),
                                text,
                            });
                    }
                })
                .expect("the log reader");
        }
        Self {
            child: Some(child),
            home: Some(home),
            fixture,
            lines,
            bus,
        }
    }

    /// The directory the session runs in.
    pub fn home(&self) -> &Home {
        self.home
            .as_ref()
            .expect("the home is held until the session is taken apart")
    }

    /// The process id of the process `gnoblin` was started as.
    pub fn pid(&self) -> u32 {
        self.child.as_ref().expect("the process is held").id()
    }

    /// The tree's socket.
    pub fn ipc(&self) -> PathBuf {
        self.home().root().join("ipc.sock")
    }

    /// The Wayland socket clients connect to.
    pub fn wayland(&self) -> PathBuf {
        self.home().root().join(gnoblin_wayland::DEFAULT_SOCKET_NAME)
    }

    /// The address of the session's message bus, which a guardian session has and a compositor alone does not.
    pub fn bus_address(&self) -> Option<&str> {
        self.bus.as_ref().map(|bus| bus.address.as_str())
    }

    /// The directory the test and the fixture plugin command each other through.
    pub fn fixture(&self) -> &Path {
        &self.fixture
    }

    /// Everything the process has written so far.
    pub fn log(&self) -> Vec<Line> {
        self.lines
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The log as text, for a failure message.
    pub fn log_text(&self) -> String {
        self.log()
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The first line that satisfies `matches`, and when it was read.
    pub fn find(&self, matches: impl Fn(&str) -> bool) -> Option<Line> {
        self.log().into_iter().find(|line| matches(&line.text))
    }

    /// Whether the process has ended, and how.
    pub fn exited(&mut self) -> Option<ExitStatus> {
        self.child.as_mut().and_then(|child| child.try_wait().ok().flatten())
    }

    /// Waits for the process to end, within `patience`.
    pub fn wait_exit(&mut self, patience: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + patience;
        loop {
            if let Some(status) = self.exited() {
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(POLL);
        }
    }

    /// Waits until `check` holds, failing with the log if the process ends or the patience runs out.
    #[track_caller]
    pub fn wait_for(&mut self, what: &str, mut check: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if check(self) {
                return;
            }
            if let Some(status) = self.exited() {
                panic!("gnoblin ended ({status}) before: {what}\n{}", self.log_text());
            }
            assert!(Instant::now() < deadline, "never reached: {what}\n{}", self.log_text());
            std::thread::sleep(POLL);
        }
    }

    /// Waits until a line of the log satisfies `matches`, and returns it.
    #[track_caller]
    pub fn wait_log(&mut self, what: &str, matches: impl Fn(&str) -> bool) -> Line {
        self.wait_for(what, |session| session.find(&matches).is_some());
        self.find(matches).expect("the line was there")
    }

    /// How many seat claims the compositor has applied for the plugin, and how many releases, summed over what it logged. It logs a line
    /// once the calls are in force. The plugin's own log of a claim comes before that: a plugin sends its claims in a transaction, which the
    /// compositor takes in a frame of its own, and a reload sends the old generation's releases and the new one's claims in one. A chord
    /// pressed on the plugin's line can be pressed before the compositor holds the claim, or while it still holds the old one.
    pub fn claims_applied(&self) -> (usize, usize) {
        let counts = |text: &str| -> Option<(usize, usize)> {
            let (_, counts) = text.split_once("the plugin's seat claims were applied: ")?;
            let mut words = counts.split_whitespace();
            let made = words.next()?.parse().ok()?;
            let released = words.nth(1)?.parse().ok()?;
            Some((made, released))
        };
        self.log()
            .iter()
            .filter_map(|line| counts(&line.text))
            .fold((0, 0), |(made, released), (made_now, released_now)| {
                (made + made_now, released + released_now)
            })
    }

    /// Waits until the compositor has applied `made` seat claims for the plugin in all, and `released` releases: the claims of a generation
    /// that took over are in force, and the ones of the generation it replaced are gone.
    #[track_caller]
    pub fn wait_claims(&mut self, made: usize, released: usize) {
        self.wait_for(
            &format!("the compositor applies {made} seat claims and {released} releases"),
            |session| session.claims_applied() == (made, released),
        );
    }

    /// Waits until the compositor holds a seat claim on each of `chords`, written in either spelling and in any order of modifiers: the
    /// line `a seat claim holds the chord X` it logs when a claim is in force. The plugin's own log of a bind comes before that, and a
    /// chord pressed in between reaches the client instead.
    #[track_caller]
    pub fn wait_chords_held(&mut self, chords: &[String]) {
        for chord in chords {
            let wanted = chord_tokens(chord);
            self.wait_log(&format!("the compositor holds the chord {chord}"), |line| {
                line.split_once("a seat claim holds the chord ")
                    .is_some_and(|(_, held)| {
                        held.split_whitespace()
                            .next()
                            .is_some_and(|held| chord_tokens(held) == wanted)
                    })
            });
        }
    }

    /// Waits until the tree's socket accepts a connection, which is when the compositor serves.
    #[track_caller]
    pub fn wait_serving(&mut self) {
        let ipc = self.ipc();
        self.wait_for("the compositor serves its tree", |_| UnixStream::connect(&ipc).is_ok());
        let wayland = self.wayland();
        self.wait_for("the compositor serves Wayland", |_| wayland.exists());
    }

    /// Waits until the compositor serves and the plugin host has a plugin running: the line `the plugin NAME runs from PATH
    /// (generation N)` it logs when a plugin starts. Returns that line.
    #[track_caller]
    pub fn wait_plugin_runs(&mut self) -> Line {
        self.wait_serving();
        self.wait_log("a plugin runs", |line| {
            line.contains("the plugin ") && line.contains(" runs from ")
        })
    }

    /// What the fixture plugin wrote to `name`, trimmed, if it has.
    pub fn noted(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.fixture.join(name))
            .ok()
            .map(|text| text.trim().to_owned())
    }

    /// Waits for the fixture plugin to write `name`, and returns what it wrote.
    #[track_caller]
    pub fn wait_noted(&mut self, name: &str) -> String {
        self.wait_for(&format!("the fixture plugin wrote `{name}`"), |session| {
            session.noted(name).is_some()
        });
        self.noted(name).expect("the note was there")
    }

    /// Tells the fixture plugin to do `command` (`hang`, `panic`, `exit`, `fail-init`), with `text` in the file.
    ///
    /// The file is written beside its name and renamed into place: the fixture reads it as soon as it exists, and a file
    /// it found still empty made `exit` run with its default code 1 instead of the one asked for (modular job 139021814940).
    pub fn command(&self, command: &str, text: &str) {
        let part = self.fixture.join(format!("{command}.part"));
        fs::write(&part, text).expect("the command file");
        fs::rename(&part, self.fixture.join(command)).expect("the command file is put in place");
    }

    /// The maps of the process, as `/proc/<pid>/maps` has them: the paths of the files mapped.
    pub fn mapped_files(&self) -> Vec<String> {
        let maps = fs::read_to_string(format!("/proc/{}/maps", self.pid())).unwrap_or_default();
        let mut files: Vec<String> = maps
            .lines()
            .filter_map(|line| line.split_whitespace().nth(5))
            .filter(|path| path.starts_with('/'))
            .map(str::to_owned)
            .collect();
        files.sort();
        files.dedup();
        files
    }
}

impl Gnoblin {
    /// Ends the session, and gives back its home: the directories and files it ran in, for a session that starts over them (a
    /// setting the first login wrote and only the next one reads).
    pub fn into_home(mut self) -> Home {
        self.stop();
        self.home
            .take()
            .expect("the home is held until the session is taken apart")
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            // A guardian's children are in their own process groups; ending the guardian ends them in its stop order.
            let _ = rustix::process::kill_process(
                rustix::process::Pid::from_raw(i32::try_from(child.id()).unwrap_or(i32::MAX)).expect("a pid"),
                rustix::process::Signal::TERM,
            );
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if child.try_wait().ok().flatten().is_some() {
                    return;
                }
                std::thread::sleep(POLL);
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Gnoblin {
    fn drop(&mut self) {
        self.stop();
    }
}

// ---- gnoblinctl ----------------------------------------------------------------------------------------------------------

/// `gnoblinctl ARGS` against the session, through the real entry point: the exit code, standard output and standard error.
pub fn ctl(session: &Gnoblin, args: &[&str]) -> (u8, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = gnoblinctl::run(
        args.iter().map(std::ffi::OsString::from),
        gnoblinctl::SocketConnection::at(session.ipc()),
        &mut out,
        &mut err,
    );
    (
        code,
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    )
}

/// `gnoblinctl plugin list --json`: one object per plugin, in load order.
#[track_caller]
pub fn plugin_rows(session: &Gnoblin) -> Vec<serde_json::Value> {
    let (code, out, err) = ctl(session, &["plugin", "list", "--json"]);
    assert_eq!((code, err.as_str()), (0, ""), "{out}");
    match serde_json::from_str(&out).expect("`plugin list --json` prints JSON") {
        serde_json::Value::Array(rows) => rows,
        other => panic!("`plugin list --json` prints an array: {other}"),
    }
}

/// The row of the plugin `name` in `plugin list --json`, if the session has it.
pub fn plugin_row(session: &Gnoblin, name: &str) -> Option<serde_json::Value> {
    plugin_rows(session).into_iter().find(|row| row["name"] == name)
}

/// The generation a start line of the plugin host (`the plugin NAME runs from PATH (generation N)`) names. Generation numbers are
/// the process's, and the std host's own context takes one first, so a test reads a plugin's first generation and never assumes 1.
#[track_caller]
pub fn generation_of(line: &str) -> u32 {
    let at = line.find("(generation ").expect("the start line names its generation") + "(generation ".len();
    let digits: String = line[at..].chars().take_while(char::is_ascii_digit).collect();
    digits.parse().expect("a generation number")
}

/// Waits (up to [`PATIENCE`]) until `plugin list` shows the plugin `name` in `state`, and returns its row.
#[track_caller]
pub fn wait_plugin_state(session: &mut Gnoblin, name: &str, state: &str) -> serde_json::Value {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(row) = plugin_row(session, name).filter(|row| row["state"] == state) {
            return row;
        }
        if let Some(status) = session.exited() {
            panic!(
                "gnoblin ended ({status}) before {name} was {state}\n{}",
                session.log_text()
            );
        }
        assert!(
            Instant::now() < deadline,
            "{name} never became {state}: plugin list shows {:#?}\n{}",
            plugin_rows(session),
            session.log_text()
        );
        std::thread::sleep(POLL);
    }
}

/// Saves `text` over `live` the way an editor does: a temporary file in the same directory, renamed over the target.
pub fn save_over(live: &Path, text: &str) {
    let part = live.with_extension("kdl.part");
    fs::write(&part, text).expect("the replacement is written");
    fs::rename(&part, live).expect("the replacement takes the name");
}

// ---- reading the scene ---------------------------------------------------------------------------------------------------

/// The size of the first screen of the tree.
pub fn screen_size(ipc: &Path) -> (f64, f64) {
    let nodes = super::snapshot(ipc);
    let screen = nodes
        .iter()
        .find(|node| node.class == "screen")
        .expect("the tree has a screen");
    let value = |key: &str| {
        screen
            .props
            .iter()
            .find(|prop| prop.key == key)
            .map_or(0.0, |prop| prop.value_double)
    };
    (value("width"), value("height"))
}

/// Waits (up to [`PATIENCE`]) until the window of `app_id` is placed by `places`: a predicate over its rectangle. A failure
/// says what the tree held, which is what the plugin had done by then.
#[track_caller]
pub fn wait_for_window(
    gnoblin: &mut Gnoblin,
    what: &str,
    app_id: &str,
    places: impl Fn(&super::Window) -> bool,
) -> super::Window {
    let ipc = gnoblin.ipc();
    let deadline = Instant::now() + PATIENCE;
    loop {
        let windows = super::scene(&ipc);
        if let Some(window) = windows.iter().find(|window| window.app_id == app_id && places(window)) {
            return window.clone();
        }
        if let Some(status) = gnoblin.exited() {
            panic!("gnoblin ended ({status}) before: {what}\n{}", gnoblin.log_text());
        }
        assert!(
            Instant::now() < deadline,
            "never reached: {what}\nthe tree held {windows:?} on a screen of {:?}\nnodes (id, class, parent): {:?}\n{}",
            screen_size(&ipc),
            super::snapshot(&ipc)
                .iter()
                .map(|node| (node.id, node.class.clone(), node.parent))
                .collect::<Vec<_>>(),
            gnoblin.log_text()
        );
        std::thread::sleep(POLL);
    }
}

/// Waits (up to [`PATIENCE`]) until `held` is true of the nodes of the tree, and returns the nodes it was true of. For the nodes a plugin
/// made: they reach the tree after the lines the plugin logs about them. The plugin sends what its start wrote from its first dispatch after
/// it serves, and the compositor applies it on its own thread, so a snapshot read once after those lines misses the nodes some of the time.
/// A failure says what the tree held.
#[track_caller]
pub fn wait_for_nodes(
    gnoblin: &mut Gnoblin,
    what: &str,
    held: impl Fn(&[gnoblin_proto::tree::snapshot_node::Properties]) -> bool,
) -> Vec<gnoblin_proto::tree::snapshot_node::Properties> {
    let ipc = gnoblin.ipc();
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(status) = gnoblin.exited() {
            panic!("gnoblin ended ({status}) before: {what}\n{}", gnoblin.log_text());
        }
        let nodes = super::snapshot(&ipc);
        if held(&nodes) {
            return nodes;
        }
        assert!(
            Instant::now() < deadline,
            "never reached: {what}\nnodes (id, class, parent): {:?}\n{}",
            nodes
                .iter()
                .map(|node| (node.id, node.class.clone(), node.parent))
                .collect::<Vec<_>>(),
            gnoblin.log_text()
        );
        std::thread::sleep(POLL);
    }
}

/// The ids of the windows of the tree by their application id, for a test that asks whether they are the same windows.
pub fn scene_ids(ipc: &Path) -> std::collections::BTreeMap<String, u64> {
    super::ids(&super::scene(ipc))
}

// ---- typing --------------------------------------------------------------------------------------------------------------

/// A keymap that compiles against the system's xkb data.
const KEYMAP: &str = "xkb_keymap {\n\
    xkb_keycodes { include \"evdev+aliases(qwerty)\" };\n\
    xkb_types { include \"complete\" };\n\
    xkb_compat { include \"complete\" };\n\
    xkb_symbols { include \"pc+us+inet(evdev)\" };\n\
    xkb_geometry { include \"pc(pc105)\" };\n\
};\n";

/// evdev codes of the keys the tests press.
pub const KEY_LEFTMETA: u32 = 125;
pub const KEY_O: u32 = 24;
pub const KEY_SPACE: u32 = 57;
pub const KEY_ENTER: u32 = 28;
pub const KEY_1: u32 = 2;
pub const KEY_3: u32 = 4;
pub const KEY_5: u32 = 6;
pub const KEY_Q: u32 = 16;
pub const KEY_M: u32 = 50;
pub const KEY_N: u32 = 49;
pub const KEY_R: u32 = 19;
pub const KEY_T: u32 = 20;
pub const KEY_X: u32 = 45;
pub const KEY_RIGHT: u32 = 106;
pub const KEY_DOWN: u32 = 108;
pub const KEY_E: u32 = 18;
pub const KEY_TAB: u32 = 15;
pub const KEY_A: u32 = 30;
pub const KEY_B: u32 = 48;
pub const KEY_G: u32 = 34;
pub const KEY_P: u32 = 25;
pub const KEY_S: u32 = 31;
pub const KEY_D: u32 = 32;
pub const KEY_UP: u32 = 103;
pub const KEY_ESC: u32 = 1;

/// The kernel's code of the left mouse button.
pub const BTN_LEFT: u32 = 0x110;

/// The `Mod4` bit of an xkb modifier mask, which `pc+us` gives the Super keys.
const MOD_SUPER: u32 = 1 << 6;

/// The `Shift` bit of an xkb modifier mask.
const MOD_SHIFT: u32 = 1;

/// The `Mod1` bit of an xkb modifier mask, which `pc+us` gives the Alt keys.
const MOD_ALT: u32 = 1 << 3;

/// The kernel's code of the left Alt key.
const KEY_LEFTALT: u32 = 56;

/// The kernel's code of the left Shift key.
const KEY_LEFTSHIFT: u32 = 42;

struct Typing;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Typing {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

wayland_client::delegate_noop!(Typing: ignore wl_seat::WlSeat);
wayland_client::delegate_noop!(Typing: ignore ZwpVirtualKeyboardManagerV1);
wayland_client::delegate_noop!(Typing: ignore ZwpVirtualKeyboardV1);
wayland_client::delegate_noop!(Typing: ignore ZwlrVirtualPointerManagerV1);
wayland_client::delegate_noop!(Typing: ignore ZwlrVirtualPointerV1);

/// A virtual keyboard on the session's own socket: the way an on-screen keyboard types, and the one door into a session
/// that runs as a process, which has no input tap.
pub struct Typist {
    _connection: Connection,
    queue: EventQueue<Typing>,
    keyboard: ZwpVirtualKeyboardV1,
    clock: u32,
}

impl Typist {
    pub fn connect(socket: &Path) -> Self {
        let stream = UnixStream::connect(socket).expect("the session is listening");
        let connection = Connection::from_socket(stream).expect("a client connection");
        let (globals, mut queue) = registry_queue_init::<Typing>(&connection).expect("the global list");
        let qh = queue.handle();
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ()).expect("the session advertises wl_seat");
        let manager: ZwpVirtualKeyboardManagerV1 = globals
            .bind(&qh, 1..=1, ())
            .expect("the session advertises zwp_virtual_keyboard_manager_v1");
        let keyboard = manager.create_virtual_keyboard(&seat, &qh, ());
        let mut keymap = tempfile::tempfile().expect("a file for the keymap");
        std::io::Write::write_all(&mut keymap, KEYMAP.as_bytes()).expect("the keymap is written");
        keyboard.keymap(1, keymap.as_fd(), u32::try_from(KEYMAP.len()).expect("a small keymap"));
        queue.roundtrip(&mut Typing).expect("the keymap is delivered");
        Self {
            _connection: connection,
            queue,
            keyboard,
            clock: 1000,
        }
    }

    fn key(&mut self, code: u32, pressed: bool) {
        self.clock += 10;
        self.keyboard.key(self.clock, code, u32::from(pressed));
    }

    /// Presses `key` and lets it go.
    pub fn tap(&mut self, key: u32) {
        self.key(key, true);
        self.key(key, false);
        self.queue.roundtrip(&mut Typing).expect("the keys are delivered");
    }

    /// Presses `Super` and `key` together and lets both go.
    pub fn super_plus(&mut self, key: u32) {
        self.key(KEY_LEFTMETA, true);
        self.keyboard.modifiers(MOD_SUPER, 0, 0, 0);
        self.key(key, true);
        self.key(key, false);
        self.keyboard.modifiers(0, 0, 0, 0);
        self.key(KEY_LEFTMETA, false);
        self.queue.roundtrip(&mut Typing).expect("the keys are delivered");
    }

    /// Presses `Super`, `Shift` and `key` together and lets them go.
    pub fn super_shift_plus(&mut self, key: u32) {
        self.key(KEY_LEFTMETA, true);
        self.key(KEY_LEFTSHIFT, true);
        self.keyboard.modifiers(MOD_SUPER | MOD_SHIFT, 0, 0, 0);
        self.key(key, true);
        self.key(key, false);
        self.keyboard.modifiers(0, 0, 0, 0);
        self.key(KEY_LEFTSHIFT, false);
        self.key(KEY_LEFTMETA, false);
        self.queue.roundtrip(&mut Typing).expect("the keys are delivered");
    }

    /// Presses `Alt` and `key` together and lets both go.
    pub fn alt_plus(&mut self, key: u32) {
        self.key(KEY_LEFTALT, true);
        self.keyboard.modifiers(MOD_ALT, 0, 0, 0);
        self.key(key, true);
        self.key(key, false);
        self.keyboard.modifiers(0, 0, 0, 0);
        self.key(KEY_LEFTALT, false);
        self.queue.roundtrip(&mut Typing).expect("the keys are delivered");
    }

    /// Presses `Super` and keeps it down: a pointer button pressed now is a button pressed with `Super`.
    pub fn hold_super(&mut self) {
        self.key(KEY_LEFTMETA, true);
        self.keyboard.modifiers(MOD_SUPER, 0, 0, 0);
        self.queue.roundtrip(&mut Typing).expect("the keys are delivered");
    }

    /// Lets `Super` go.
    pub fn release_super(&mut self) {
        self.keyboard.modifiers(0, 0, 0, 0);
        self.key(KEY_LEFTMETA, false);
        self.queue.roundtrip(&mut Typing).expect("the keys are delivered");
    }

    /// Presses `Alt` and keeps it down: a key tapped now is tapped with `Alt`, as Alt+Tab is pressed again and again.
    pub fn hold_alt(&mut self) {
        self.key(KEY_LEFTALT, true);
        self.keyboard.modifiers(MOD_ALT, 0, 0, 0);
        self.queue.roundtrip(&mut Typing).expect("the keys are delivered");
    }

    /// Lets `Alt` go.
    pub fn release_alt(&mut self) {
        self.keyboard.modifiers(0, 0, 0, 0);
        self.key(KEY_LEFTALT, false);
        self.queue.roundtrip(&mut Typing).expect("the keys are delivered");
    }
}

/// A virtual pointer on the session's own socket, as a remote-control client moves and clicks the session's pointer: the one door into a
/// session that runs as a process for a press, which is what earns a client the serial it asks for its window menu with.
pub struct Pointer {
    _connection: Connection,
    queue: EventQueue<Typing>,
    pointer: ZwlrVirtualPointerV1,
    extent: (u32, u32),
    clock: u32,
}

impl Pointer {
    /// A pointer over an output of `extent` logical pixels.
    pub fn connect(socket: &Path, extent: (u32, u32)) -> Self {
        let stream = UnixStream::connect(socket).expect("the session is listening");
        let connection = Connection::from_socket(stream).expect("a client connection");
        let (globals, mut queue) = registry_queue_init::<Typing>(&connection).expect("the global list");
        let qh = queue.handle();
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ()).expect("the session advertises wl_seat");
        let manager: ZwlrVirtualPointerManagerV1 = globals
            .bind(&qh, 1..=2, ())
            .expect("the session advertises zwlr_virtual_pointer_manager_v1");
        let pointer = manager.create_virtual_pointer(Some(&seat), &qh, ());
        queue.roundtrip(&mut Typing).expect("the pointer is made");
        Self {
            _connection: connection,
            queue,
            pointer,
            extent,
            clock: 1000,
        }
    }

    /// Moves the pointer to (`x`, `y`) in the output's logical pixels.
    pub fn move_to(&mut self, x: u32, y: u32) {
        self.clock += 10;
        self.pointer
            .motion_absolute(self.clock, x, y, self.extent.0, self.extent.1);
        self.pointer.frame();
        self.queue.roundtrip(&mut Typing).expect("the motion is delivered");
    }

    /// Presses `button` and lets it go.
    pub fn click(&mut self, button: u32) {
        for state in [wl_pointer::ButtonState::Pressed, wl_pointer::ButtonState::Released] {
            self.clock += 10;
            self.pointer.button(self.clock, button, state);
            self.pointer.frame();
        }
        self.queue.roundtrip(&mut Typing).expect("the click is delivered");
    }

    /// Presses (`true`) or lets go of (`false`) `button`, which stays as it is until the next call.
    pub fn button(&mut self, button: u32, pressed: bool) {
        let state = if pressed {
            wl_pointer::ButtonState::Pressed
        } else {
            wl_pointer::ButtonState::Released
        };
        self.clock += 10;
        self.pointer.button(self.clock, button, state);
        self.pointer.frame();
        self.queue.roundtrip(&mut Typing).expect("the button is delivered");
    }
}

/// The words of a chord, lowercase and sorted, so two spellings of one chord compare equal.
fn chord_tokens(chord: &str) -> Vec<String> {
    let mut tokens: Vec<String> = chord
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    tokens.sort();
    tokens
}

/// The chords a `config.kdl` text binds in `shortcuts` entries: each `binding="X"` property and `binding "X"` child.
pub fn bindings_of(config: &str) -> Vec<String> {
    let mut chords = Vec::new();
    let mut rest = config;
    while let Some(at) = rest.find("binding") {
        rest = &rest[at + "binding".len()..];
        let value = rest.trim_start_matches(['=', ' ']);
        if let Some(quoted) = value.strip_prefix('"')
            && let Some(end) = quoted.find('"')
        {
            chords.push(quoted[..end].to_owned());
        }
    }
    chords
}
