//! The devkit's library against a real headless session, with no window: what the menu does, checked where it lands.
//!
//! Each test starts the installed layout of the build tree's `gnoblin` (a private prefix with the core, std and services
//! libraries and the bundled plugins, as `cargo xtask dist` lays them out) through [`NestedSession::start`], in a private
//! home, and drives it through [`DevkitLink`] as the devkit's window does:
//!
//! - an output added with `output.add` appears in the graph at the size asked for, and goes with `output.remove`;
//! - the devkit link shows each output's frame at the output's size, the next one only once the window showed the one
//!   before, and a client's window in it; a click sent over the link reaches that client;
//! - a plugin switched off and on again is written to the session's `config.kdl` and applied by the session, also when
//!   the session was started with a renderer written over the configuration's;
//! - the stats overlay's status names the session's configuration file, its revision and its plugins, counts a warning,
//!   sees an error refuse the file with the revision kept, and times a new revision;
//! - a renderer asked for is the one the session is started with, `auto` falls back to software on a machine without a
//!   render node, and a GLES session starts on a machine with one (skipped, with the reason, without);
//! - a TERM to the devkit stops its session (guardian, compositor, services) and removes its runtime directory;
//! - a chord of the *Send keys* menu sent over the link runs the session's binding of it, its modifier held.
//!
//! The launcher is `$GNOBLIN_LAUNCHER`, else the `gnoblin` in the target directory beside `gnoblin-devkit`, which
//! `cargo build -p gnoblin-bin` writes; either needs `cargo xtask stage`, which puts the libraries and the bundled plugins
//! beside it.

use std::io::BufRead as _;
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gnoblin_devkit::chords;
use gnoblin_devkit::display::{DisplayHandle, MemoryFrame, Pixels};
use gnoblin_devkit::launch::{self, LaunchOptions, NestedSession};
use gnoblin_devkit::link::{DevkitLink, DevkitOutput, DevkitWindow};
use gnoblin_devkit::plugins;
use gnoblin_devkit::renderer::{self, Renderer, RendererChoice};
use gnoblin_devkit::status::{Problems, SessionStatus, StatusWatch};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

/// How long a test waits for a state before it fails. A passing run never waits this long.
const PATIENCE: Duration = Duration::from_secs(60);

/// How often a wait looks again.
const POLL: Duration = Duration::from_millis(20);

/// The evdev code of the left button.
const BTN_LEFT: u32 = 0x110;

/// The size of the test client's buffer.
const CLIENT_SIZE: (i32, i32) = (200, 150);

/// The private prefix every test's session runs from, laid out once, before any test starts a process (a copy still open
/// for writing in a forked child would make its exec fail with "text file busy").
///
/// It is a directory in the target directory, of hard links to the staged files: the launcher finds the libraries beside
/// its own file (`$ORIGIN/../lib`) and the core the bundled plugins beside the file it is mapped from
/// (`<libdir>/gnoblin/plugins`), so a symbolic link, which resolves to the target directory, would find neither. A static
/// is never dropped, so the prefixes earlier runs left are removed first; their links would keep old builds on disk.
static PREFIX: LazyLock<tempfile::TempDir> = LazyLock::new(|| {
    const NAME: &str = "gnoblin-devkit-prefix-";
    let launcher = std::env::var_os("GNOBLIN_LAUNCHER").map_or_else(
        || PathBuf::from(env!("CARGO_BIN_EXE_gnoblin-devkit")).with_file_name("gnoblin"),
        PathBuf::from,
    );
    assert!(
        launcher.is_file(),
        "{} is not there: build it (`cargo build -p gnoblin-bin`) and stage it (`cargo xtask stage`), or set GNOBLIN_LAUNCHER",
        launcher.display()
    );
    let built = launcher.parent().expect("the launcher's directory");
    for entry in std::fs::read_dir(built)
        .expect("the launcher's directory lists")
        .flatten()
    {
        if entry.file_name().to_string_lossy().starts_with(NAME) {
            std::fs::remove_dir_all(entry.path()).expect("an earlier run's prefix is removed");
        }
    }
    let root = tempfile::Builder::new()
        .prefix(NAME)
        .tempdir_in(built)
        .expect("a prefix");
    let plugins = root.path().join("lib/gnoblin/plugins");
    std::fs::create_dir_all(root.path().join("bin")).expect("bin");
    std::fs::create_dir_all(&plugins).expect("lib/gnoblin/plugins");
    // The staged names are symbolic links to Cargo's files; the prefix links those files under the staged names.
    let link = |from: PathBuf, to: PathBuf| {
        let file = std::fs::canonicalize(&from).unwrap_or_else(|error| panic!("{}: {error}", from.display()));
        std::fs::hard_link(&file, &to)
            .unwrap_or_else(|error| panic!("{} -> {}: {error}", file.display(), to.display()));
    };
    link(launcher.clone(), root.path().join("bin/gnoblin"));
    for library in [
        "libgnoblin-core.so.1",
        "libgnoblin-std.so.1",
        "libgnoblin-services.so.1",
    ] {
        link(built.join(library), root.path().join("lib").join(library));
    }
    for name in gnoblin_kdl::BUNDLED {
        let file = format!("lib{}.so", name.replace('-', "_"));
        assert!(
            built.join(&file).is_file(),
            "{} is missing: `cargo xtask stage` builds the bundled plugins",
            built.join(&file).display()
        );
        link(built.join(&file), plugins.join(&file));
    }
    root
});

/// The variable a test's child process (`a_term_signal_stops_…`) reads its parent's prefix from, so it does not lay out
/// one of its own (which removes the prefixes it finds, the parent's among them).
const PREFIX_VARIABLE: &str = "GNOBLIN_DEVKIT_TEST_PREFIX";

fn prefix() -> &'static Path {
    static SHARED: LazyLock<Option<PathBuf>> = LazyLock::new(|| std::env::var_os(PREFIX_VARIABLE).map(PathBuf::from));
    match SHARED.as_deref() {
        Some(shared) => shared,
        None => PREFIX.path(),
    }
}

/// A started session in a private home, and the devkit's link to it.
struct Fixture {
    link: DevkitLink,
    session: NestedSession,
    /// What the session draws with, as [`launch::start_with`] answered.
    renderer: Option<Renderer>,
    /// What the renderer choice came to.
    notes: Vec<String>,
    home: tempfile::TempDir,
}

impl Fixture {
    fn start() -> Self {
        Self::start_with(RendererChoice::Config)
    }

    fn start_with(choice: RendererChoice) -> Self {
        Self::start_in(
            tempfile::Builder::new()
                .prefix("gnoblin-devkit-home-")
                .tempdir()
                .expect("a home"),
            choice,
        )
    }

    /// Starts a session in `home`, which may hold a `config/gnoblin/config.kdl` the session's `devkit.kdl` includes.
    fn start_in(home: tempfile::TempDir, choice: RendererChoice) -> Self {
        let gnoblin = prefix().join("bin/gnoblin");
        let root = home.path();
        let config_dir = root.join("config/gnoblin");
        let config = plugins::devkit_config(&config_dir).expect("devkit.kdl");
        let env = [
            ("XDG_CONFIG_HOME", root.join("config")),
            ("XDG_DATA_HOME", root.join("data")),
            ("XDG_DATA_DIRS", root.join("share")),
            ("HOME", root.join("home")),
        ]
        .into_iter()
        .map(|(key, value)| (key.into(), value.into_os_string()))
        // `cargo test` puts the target directory on `LD_LIBRARY_PATH`, which the loader searches before the launcher's
        // `$ORIGIN/../lib`: the session would map the core from there and miss the prefix's bundled plugins.
        .chain([
            ("GNOBLIN_LOG".into(), "info".into()),
            ("LD_LIBRARY_PATH".into(), "".into()),
        ])
        .collect();
        let options = LaunchOptions {
            gnoblin,
            config,
            // No PipeWire daemon is needed: the session publishes no screen cast in these tests.
            pipewire: Some(root.join("no-pipewire")),
            env,
            renderer: None,
        };
        let started =
            launch::start_with(&options, choice).unwrap_or_else(|error| panic!("the session starts: {error}"));
        let session = started.session;
        let link = DevkitLink::connect(session.ipc(), session.config().to_path_buf())
            .unwrap_or_else(|error| panic!("the devkit connects: {error}\n{}", session.log().tail(60)));
        Self {
            link,
            session,
            renderer: started.renderer,
            notes: started.notes,
            home,
        }
    }

    /// The session's log, for a failure message.
    fn log(&self) -> String {
        self.session.log().tail(80)
    }
}

#[test]
fn an_added_output_appears_at_its_size_and_goes_when_removed() {
    let mut fixture = Fixture::start();
    let first = fixture
        .link
        .wait_for("the first output", PATIENCE, |link| link.outputs().into_iter().next())
        .unwrap_or_else(|error| panic!("{error}\n{}", fixture.log()));
    let added = fixture
        .link
        .add_output(800, 600, 150, PATIENCE)
        .unwrap_or_else(|error| panic!("output.add: {error}\n{}", fixture.log()));
    assert_ne!(added.number, first.number);
    assert_eq!(added.pixels(), Some((800, 600)), "{added:?}");
    assert_eq!(added.scale_percent(), 150, "{added:?}");
    assert_eq!(
        (added.width, added.height),
        (533, 400),
        "the logical size is the mode over the scale: {added:?}"
    );
    assert!(added.connector.starts_with("HEADLESS-"), "{added:?}");
    let numbers: Vec<u64> = fixture.link.outputs().iter().map(|output| output.number).collect();
    assert!(
        numbers.contains(&first.number) && numbers.contains(&added.number),
        "{numbers:?}"
    );

    fixture
        .link
        .remove_output(added.number)
        .unwrap_or_else(|error| panic!("output.remove: {error}\n{}", fixture.log()));
    fixture
        .link
        .wait_for("the added output gone", PATIENCE, |link| {
            (!link.outputs().iter().any(|output| output.number == added.number)).then_some(())
        })
        .unwrap_or_else(|error| panic!("{error}\n{}", fixture.log()));
    assert!(
        fixture
            .link
            .outputs()
            .iter()
            .any(|output| output.number == first.number),
        "the first output stays"
    );
}

/// The started session's devkit link, taking frames in memory (the test reads their pixels), and its first output.
fn display_of(fixture: &mut Fixture) -> (DisplayHandle, DevkitOutput) {
    let display = fixture.session.display();
    display.set_formats(Vec::new());
    let first = fixture
        .link
        .wait_for("the first output", PATIENCE, |link| link.outputs().into_iter().next())
        .unwrap_or_else(|error| panic!("{error}\n{}", fixture.log()));
    (display, first)
}

/// Waits for the next frame of output `connector` on the link.
fn next_frame(fixture: &Fixture, display: &DisplayHandle, connector: &str) -> (u64, MemoryFrame) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(frame) = display.take(connector) {
            match frame.pixels {
                Pixels::Memory(memory) => return (frame.sequence, memory),
                Pixels::Gpu(_) => panic!("a frame in a GPU buffer, though the window imports none"),
            }
        }
        assert!(
            !display.ended(),
            "the link ended before a frame of {connector}\n{}",
            fixture.log()
        );
        assert!(
            Instant::now() < deadline,
            "no frame of {connector} came over the link\n{}",
            fixture.log()
        );
        std::thread::sleep(POLL);
    }
}

/// The red, green, blue and alpha of `frame` at pixel `(x, y)`.
fn pixel(frame: &MemoryFrame, x: u32, y: u32) -> [u8; 4] {
    let at = (y * frame.stride + x * 4) as usize;
    frame.data[at..at + 4].try_into().expect("four bytes")
}

#[test]
fn the_link_shows_each_outputs_frame_and_sends_the_next_once_the_window_showed_it() {
    let mut fixture = Fixture::start();
    let (display, first) = display_of(&mut fixture);
    let connector = first.connector.clone();
    let (sequence, frame) = next_frame(&fixture, &display, &connector);
    assert_eq!(
        Some((frame.width, frame.height)),
        first.pixels(),
        "a frame is the output's mode: {first:?}"
    );

    // A window opening is damage, but the window has not shown the frame it holds: no other comes.
    let _client = TestClient::start(fixture.session.wayland(), "devkit-frames");
    let window: DevkitWindow = fixture
        .link
        .wait_for("the test client's window", PATIENCE, |link| {
            link.windows()
                .into_iter()
                .find(|window| window.title == "devkit-frames" && window.width > 0)
        })
        .unwrap_or_else(|error| panic!("{error}\n{}", fixture.log()));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        display.frames(&connector),
        1,
        "no frame comes while the one before is not shown"
    );

    // Shown: the next frames come, and one shows the client's grey buffer in the middle of its window.
    display.shown(&connector, sequence);
    let (x, y) = (
        u32::try_from(window.x - first.x + i64::from(CLIENT_SIZE.0 / 2)).expect("on the output"),
        u32::try_from(window.y - first.y + i64::from(CLIENT_SIZE.1 / 2)).expect("on the output"),
    );
    let deadline = Instant::now() + PATIENCE;
    loop {
        let (sequence, frame) = next_frame(&fixture, &display, &connector);
        let seen = pixel(&frame, x, y);
        display.shown(&connector, sequence);
        if seen == [0x80, 0x80, 0x80, 0xff] {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the client's window never showed at ({x}, {y}): last {seen:?}\n{}",
            fixture.log()
        );
    }
}

#[test]
fn a_click_sent_over_the_devkit_link_reaches_a_client() {
    let mut fixture = Fixture::start();
    let (display, first) = display_of(&mut fixture);
    let client = TestClient::start(fixture.session.wayland(), "devkit-link-click");
    let window: DevkitWindow = fixture
        .link
        .wait_for("the test client's window", PATIENCE, |link| {
            link.windows()
                .into_iter()
                .find(|window| window.title == "devkit-link-click" && window.width > 0)
        })
        .unwrap_or_else(|error| panic!("{error}\n{}", fixture.log()));
    let deadline = Instant::now() + PATIENCE;
    while !display.is_ready() {
        assert!(
            Instant::now() < deadline,
            "the compositor never took the link\n{}",
            fixture.log()
        );
        std::thread::sleep(POLL);
    }
    // The middle of the client's buffer, in the output's coordinates.
    #[allow(clippy::cast_precision_loss)]
    let (x, y) = (
        (window.x - first.x) as f64 + f64::from(CLIENT_SIZE.0) / 2.0,
        (window.y - first.y) as f64 + f64::from(CLIENT_SIZE.1) / 2.0,
    );
    let deadline = Instant::now() + PATIENCE;
    while !client.saw(|event| matches!(event, Seen::Enter)) {
        display.motion(&first.connector, x, y);
        assert!(
            Instant::now() < deadline,
            "the client never saw the pointer: {:?}\n{}",
            client.seen(),
            fixture.log()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    display.button(BTN_LEFT, true);
    display.button(BTN_LEFT, false);
    let deadline = Instant::now() + PATIENCE;
    while !(client.saw(|event| *event == Seen::Button(BTN_LEFT, true))
        && client.saw(|event| *event == Seen::Button(BTN_LEFT, false)))
    {
        assert!(
            Instant::now() < deadline,
            "the client never saw the click: {:?}\n{}",
            client.seen(),
            fixture.log()
        );
        std::thread::sleep(POLL);
    }
}

#[test]
fn a_chord_sent_over_the_link_runs_the_sessions_binding_with_its_modifier_held() {
    let home = tempfile::Builder::new()
        .prefix("gnoblin-devkit-home-")
        .tempdir()
        .expect("a home");
    let marks = home.path().join("marks");
    std::fs::create_dir_all(&marks).expect("marks");
    let config_dir = home.path().join("config/gnoblin");
    std::fs::create_dir_all(&config_dir).expect("the configuration directory");
    // Super+L as a lock key is written in a `shortcuts` block; a binding of L alone tells a chord from its last key.
    let (with_super, alone) = (marks.join("super-l"), marks.join("l"));
    std::fs::write(
        config_dir.join("config.kdl"),
        format!(
            "shortcuts {{\n    lock binding=\"Super+l\" command=\"touch {}\"\n    \
             letter binding=\"l\" command=\"touch {}\"\n}}\n",
            with_super.display(),
            alone.display()
        ),
    )
    .expect("config.kdl");
    let mut fixture = Fixture::start_in(home, RendererChoice::Config);
    let (display, _) = display_of(&mut fixture);
    let deadline = Instant::now() + PATIENCE;
    while !display.is_ready() {
        assert!(
            Instant::now() < deadline,
            "the compositor never took the link\n{}",
            fixture.log()
        );
        std::thread::sleep(POLL);
    }
    // The menu's chords as the window makes them: Super+L is labelled with the session's own name for it.
    let menu = chords::menu(&chords::session_shortcuts(fixture.link.config()));
    let chord = menu
        .iter()
        .find(|chord| chord.name == "Super+L")
        .expect("Super+L is in Send keys");
    assert_eq!(chord.action.as_deref(), Some("lock"), "{menu:#?}");
    // The shortcuts plugin binds once it runs; until then a chord does nothing, so it is sent again until it acts.
    let deadline = Instant::now() + PATIENCE;
    while !with_super.exists() {
        display.chord(&chord.keys);
        assert!(
            Instant::now() < deadline,
            "Super+L sent over the link never ran its binding\n{}",
            fixture.log()
        );
        std::thread::sleep(Duration::from_millis(250));
    }
    assert!(
        !alone.exists(),
        "the chord's L was pressed with Super held: the binding of L alone did not run"
    );
}

#[test]
fn a_plugin_switch_is_written_to_config_kdl_and_applied_by_the_session() {
    plugin_switch_round_trip(&mut Fixture::start());
}

/// Polls `watch` on `fixture`'s session until its status (`from` until it answers a new one) answers `ready`, and answers
/// that status.
fn status_until(
    fixture: &mut Fixture,
    watch: &mut StatusWatch,
    from: &SessionStatus,
    what: &str,
    ready: impl Fn(&SessionStatus) -> bool,
) -> SessionStatus {
    let deadline = Instant::now() + PATIENCE;
    let mut last = from.clone();
    loop {
        fixture
            .link
            .pump()
            .unwrap_or_else(|error| panic!("{error}\n{}", fixture.log()));
        if let Some(status) = watch.poll(&mut fixture.link, Instant::now()) {
            last = status;
        }
        if ready(&last) {
            return last;
        }
        assert!(Instant::now() < deadline, "never {what}: {last:#?}\n{}", fixture.log());
        std::thread::sleep(POLL);
    }
}

#[test]
fn the_overlays_status_reads_the_configuration_and_follows_its_edits() {
    let mut fixture = Fixture::start();
    let mut watch = StatusWatch::default();
    let menu = |status: &SessionStatus| {
        status
            .plugins
            .iter()
            .flatten()
            .find(|row| row.name == "window-menu")
            .map(|row| row.state.clone())
    };
    let came = status_until(
        &mut fixture,
        &mut watch,
        &SessionStatus::default(),
        "a revision",
        |status| status.revision.is_some(),
    );
    assert_eq!(
        came.reloaded, None,
        "the revision in force when the devkit came has no time"
    );
    // The plugins load after the session is up: the first reads may list them still loading.
    let first = status_until(&mut fixture, &mut watch, &came, "window-menu running", |status| {
        menu(status).as_deref() == Some("running")
    });
    let config = fixture.session.config().to_path_buf();
    assert_eq!(first.config.as_deref(), Some(config.as_path()), "{first:#?}");
    let clean = Problems {
        count: 0,
        refused: false,
    };
    let warning = Problems {
        count: 1,
        refused: false,
    };
    assert_eq!(
        first.problems,
        Some(warning),
        "devkit.kdl's optional include of a config.kdl that is not there is a warning"
    );

    // The included file appears: the watch sees it and reads the files again.
    let included = config.with_file_name("config.kdl");
    std::fs::write(&included, "").expect("write config.kdl");
    let appeared = status_until(
        &mut fixture,
        &mut watch,
        &first,
        "no problem once config.kdl is there",
        |status| status.problems == Some(clean),
    );

    let original = std::fs::read_to_string(&config).expect("devkit.kdl");
    // A near miss of a section's name: a warning, and the session keeps using the file. It takes the section for a
    // plugin's that is not installed, which is in its next revision.
    std::fs::write(&config, format!("{original}compositr {{\n}}\n")).expect("write devkit.kdl");
    let listed = |status: &SessionStatus, name: &str| {
        status
            .plugins
            .iter()
            .flatten()
            .find(|row| row.name == name)
            .map(|row| row.state.clone())
    };
    let warned = status_until(&mut fixture, &mut watch, &appeared, "one warning, applied", |status| {
        status.problems == Some(warning) && listed(status, "compositr").as_deref() == Some("missing")
    });
    // A section left open: a syntax error, no document, so the session refuses the file and keeps the revision in
    // force, also after its reload of the changed file has run.
    std::fs::write(&config, format!("{original}monitors {{\n    global-scale 2\n")).expect("write devkit.kdl");
    let refused = status_until(&mut fixture, &mut watch, &warned, "refused", |status| {
        status.problems.is_some_and(|problems| problems.refused)
    });
    std::thread::sleep(Duration::from_secs(3));
    let kept = status_until(&mut fixture, &mut watch, &refused, "read after the reload", |_| true);
    assert_eq!(
        (refused.revision, kept.revision),
        (warned.revision, warned.revision),
        "{warned:#?}\n{kept:#?}"
    );
    assert_eq!(kept.problems, refused.problems);

    std::fs::write(&config, &original).expect("write devkit.kdl");
    let clean_again = status_until(&mut fixture, &mut watch, &kept, "clean again, applied", |status| {
        status.problems == Some(clean) && listed(status, "compositr").is_none()
    });
    fixture
        .link
        .set_plugin("window-menu", false)
        .unwrap_or_else(|error| panic!("the switch is written: {error}"));
    let switched = status_until(
        &mut fixture,
        &mut watch,
        &clean_again,
        "a new revision with the plugin off",
        |status| status.revision != clean_again.revision && menu(status).as_deref() == Some("disabled"),
    );
    assert!(
        switched.reloaded.is_some(),
        "a revision change the devkit saw has its time: {switched:#?}"
    );
    assert_eq!(switched.problems, Some(clean));
}

#[test]
fn a_plugin_switch_reaches_a_session_started_with_a_renderer() {
    let mut fixture = Fixture::start_with(RendererChoice::Fixed(Renderer::Software));
    assert_eq!(fixture.renderer, Some(Renderer::Software));
    // The session reads a file of its own that includes devkit.kdl; the switches still edit devkit.kdl.
    let wrapper = fixture
        .session
        .runtime_dir()
        .expect("a started session")
        .join(launch::RENDERER_CONFIG_NAME);
    let text = std::fs::read_to_string(&wrapper).unwrap_or_else(|error| panic!("{}: {error}", wrapper.display()));
    assert!(text.contains("renderer \"software\""), "{text}");
    assert_eq!(renderer::configured(&wrapper), Ok(Renderer::Software));
    assert_ne!(fixture.session.config(), wrapper.as_path());
    plugin_switch_round_trip(&mut fixture);
}

#[test]
fn auto_starts_the_first_renderer_that_draws() {
    let fixture = Fixture::start_with(RendererChoice::Auto);
    let notes = fixture.notes.join("\n");
    match renderer::render_node() {
        None => {
            assert_eq!(fixture.renderer, Some(Renderer::Software), "{notes}");
            assert!(notes.contains("no render node"), "{notes}");
        }
        Some(node) => {
            // On a GPU, GLES first; a renderer that did not start is noted with why.
            let renderer = fixture.renderer.expect("a renderer");
            assert!(
                renderer == Renderer::Gles || notes.contains("OpenGL ES did not start"),
                "{} with {node:?}: {notes}",
                renderer.label()
            );
        }
    }
}

#[test]
fn a_gles_session_starts_on_a_machine_with_a_gpu() {
    let Some(node) = renderer::render_node() else {
        eprintln!("skipped: this machine has no render node in /dev/dri, so GLES has no GPU to draw on");
        return;
    };
    let mut fixture = Fixture::start_with(RendererChoice::Fixed(Renderer::Gles));
    assert_eq!(fixture.renderer, Some(Renderer::Gles), "on {node:?}");
    fixture
        .link
        .wait_for("the first output", PATIENCE, |link| link.outputs().into_iter().next())
        .unwrap_or_else(|error| panic!("{error}\n{}", fixture.log()));
    assert!(fixture.session.exited().is_none(), "{}", fixture.log());
}

/// What a test's child process that stands in for the devkit is told by its parent: the variable is set in it.
const SIGNAL_CHILD: &str = "GNOBLIN_DEVKIT_TEST_SIGNAL_CHILD";

/// The processes whose environment names `directory` as their runtime directory: a session's.
fn processes_in(directory: &Path) -> Vec<String> {
    let wanted = format!("XDG_RUNTIME_DIR={}", directory.display());
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .bytes()
                .all(|byte| byte.is_ascii_digit())
        })
        .filter(|entry| {
            std::fs::read(entry.path().join("environ"))
                .is_ok_and(|environ| environ.split(|byte| *byte == 0).any(|pair| pair == wanted.as_bytes()))
        })
        .map(|entry| {
            let cmdline = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
            format!(
                "{} {}",
                entry.file_name().to_string_lossy(),
                String::from_utf8_lossy(&cmdline).replace('\0', " ")
            )
        })
        .collect()
}

#[test]
fn a_term_signal_stops_the_session_and_removes_its_directory() {
    const NAME: &str = "a_term_signal_stops_the_session_and_removes_its_directory";
    if std::env::var_os(SIGNAL_CHILD).is_some() {
        // The devkit stand-in: what `gnoblin-devkit` does before its window opens, then nothing until a signal.
        launch::stop_sessions_on_signals().expect("the signals are watched");
        let fixture = Fixture::start();
        let directory = fixture.session.runtime_dir().expect("a started session").to_path_buf();
        println!("HOME {}", fixture.home.path().display());
        println!("SESSION {}", directory.display());
        loop {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    let mut child = std::process::Command::new(std::env::current_exe().expect("the test binary"))
        .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
        .env(SIGNAL_CHILD, "1")
        .env(PREFIX_VARIABLE, prefix())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("the stand-in starts");
    let mut home = None;
    let mut directory = None;
    let mut said = String::new();
    let mut lines = std::io::BufReader::new(child.stdout.take().expect("its output")).lines();
    for line in lines.by_ref() {
        let line = line.expect("a line");
        said.push_str(&line);
        said.push('\n');
        if let Some(path) = line.strip_prefix("HOME ") {
            home = Some(PathBuf::from(path));
        }
        if let Some(path) = line.strip_prefix("SESSION ") {
            directory = Some(PathBuf::from(path));
            break;
        }
    }
    // The rest of what it says is read and dropped, so its writes do not fail on a closed pipe.
    std::thread::spawn(move || lines.for_each(drop));
    let directory = directory.unwrap_or_else(|| panic!("the stand-in started no session:\n{said}"));
    // The session directory is made before the guardian has started every role, so the processes are read until both run.
    let both = |running: &[String]| {
        running.iter().any(|process| process.contains("--role compositor"))
            && running.iter().any(|process| process.contains("--role services"))
    };
    let deadline = Instant::now() + PATIENCE;
    let mut running = processes_in(&directory);
    while !both(&running) && Instant::now() < deadline {
        std::thread::sleep(POLL);
        running = processes_in(&directory);
    }
    assert!(both(&running), "the session runs: {running:#?}");

    let pid = rustix::process::Pid::from_raw(i32::try_from(child.id()).expect("a pid")).expect("a pid");
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).expect("TERM is sent");
    let deadline = Instant::now() + launch::STOP_PATIENCE + PATIENCE;
    let status = loop {
        if let Some(status) = child.try_wait().expect("the stand-in is waited for") {
            break status;
        }
        assert!(Instant::now() < deadline, "the stand-in did not end after TERM");
        std::thread::sleep(POLL);
    };
    if let Some(home) = home {
        let _ = std::fs::remove_dir_all(home);
    }
    assert_eq!(
        status.code(),
        Some(128 + 15),
        "it ends as TERM would have ended it: {status}"
    );
    assert!(!directory.exists(), "{} is removed", directory.display());
    let left = processes_in(&directory);
    assert!(left.is_empty(), "nothing of the session is left: {left:#?}");
}

fn plugin_switch_round_trip(fixture: &mut Fixture) {
    const PLUGIN: &str = "window-menu";
    // Waits until the session reports the plugin `wanted` (`plugin.list` needs the link mutably, so this is a loop of
    // its own rather than `wait_for`).
    let state = |fixture: &mut Fixture, wanted: &'static str| {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let rows = fixture
                .link
                .plugins()
                .unwrap_or_else(|error| panic!("plugin.list: {error}\n{}", fixture.log()));
            let row = rows.iter().find(|row| row.name == PLUGIN);
            if row.is_some_and(|row| row.state == wanted) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{PLUGIN} never became {wanted}: {row:?}\n{}",
                fixture.log()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    state(fixture, "running");
    assert!(fixture.link.plugin_enabled(PLUGIN).expect("devkit.kdl reads"));

    fixture
        .link
        .set_plugin(PLUGIN, false)
        .unwrap_or_else(|error| panic!("the switch is written: {error}"));
    let text = std::fs::read_to_string(fixture.session.config()).expect("devkit.kdl");
    assert!(text.ends_with(&format!("{PLUGIN} false\n")), "{text}");
    assert!(!fixture.link.plugin_enabled(PLUGIN).expect("devkit.kdl reads"));
    state(fixture, "disabled");

    fixture
        .link
        .set_plugin(PLUGIN, true)
        .unwrap_or_else(|error| panic!("the switch is written: {error}"));
    let text = std::fs::read_to_string(fixture.session.config()).expect("devkit.kdl");
    assert!(
        text.ends_with(&format!("{PLUGIN} true\n")),
        "the same line, changed in place: {text}"
    );
    state(fixture, "running");
}

// ---- a Wayland client in the session ----------------------------------------------------------------------------------

/// What the test client saw of the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    Enter,
    Button(u32, bool),
}

/// A toplevel with a `CLIENT_SIZE` buffer, dispatched on a thread of its own until the session ends.
struct TestClient {
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl TestClient {
    fn start(socket: &Path, title: &str) -> Self {
        let stream = UnixStream::connect(socket).expect("the session's Wayland socket");
        let connection = Connection::from_socket(stream).expect("a Wayland connection");
        let mut queue: EventQueue<ClientState> = connection.new_event_queue();
        let handle = queue.handle();
        connection.display().get_registry(&handle, ());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut state = ClientState {
            seen: Arc::clone(&seen),
            compositor: None,
            shm: None,
            wm_base: None,
            seat: None,
            pointer: None,
            surface: None,
            buffer: None,
        };
        queue.roundtrip(&mut state).expect("the registry");
        let (Some(compositor), Some(shm), Some(wm_base)) = (&state.compositor, &state.shm, &state.wm_base) else {
            panic!("the session offers wl_compositor, wl_shm and xdg_wm_base");
        };
        let surface = compositor.create_surface(&handle, ());
        let xdg = wm_base.get_xdg_surface(&surface, &handle, ());
        let toplevel = xdg.get_toplevel(&handle, ());
        toplevel.set_title(title.to_owned());
        toplevel.set_app_id(title.to_owned());
        surface.commit();
        state.buffer = Some(buffer(shm, &handle));
        state.surface = Some(surface);
        std::thread::Builder::new()
            .name("devkit-test-client".to_owned())
            .spawn(move || {
                let _keep = (xdg, toplevel);
                while queue.blocking_dispatch(&mut state).is_ok() {}
            })
            .expect("the client thread");
        Self { seen }
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn saw(&self, test: impl Fn(&Seen) -> bool) -> bool {
        self.seen().iter().any(test)
    }
}

/// A `CLIENT_SIZE` opaque grey `argb8888` buffer in a temporary file.
fn buffer(shm: &wl_shm::WlShm, handle: &QueueHandle<ClientState>) -> wl_buffer::WlBuffer {
    use std::io::Write as _;
    let (width, height) = CLIENT_SIZE;
    let stride = width * 4;
    let size = stride * height;
    let mut file = tempfile::tempfile().expect("a buffer file");
    let pixels: Vec<u8> = [0x80, 0x80, 0x80, 0xff]
        .into_iter()
        .cycle()
        .take(usize::try_from(size).expect("a small buffer"))
        .collect();
    file.write_all(&pixels).expect("the pixels");
    let pool = shm.create_pool(file.as_fd(), size, handle, ());
    let buffer = pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, handle, ());
    pool.destroy();
    buffer
}

struct ClientState {
    seen: Arc<Mutex<Vec<Seen>>>,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    surface: Option<wl_surface::WlSurface>,
    buffer: Option<wl_buffer::WlBuffer>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for ClientState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => state.compositor = Some(registry.bind(name, version.min(4), handle, ())),
                "wl_shm" => state.shm = Some(registry.bind(name, 1, handle, ())),
                "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 1, handle, ())),
                "wl_seat" if state.seat.is_none() => state.seat = Some(registry.bind(name, version.min(5), handle, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for ClientState {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for ClientState {
    fn event(
        state: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            if let (Some(surface), Some(buffer)) = (&state.surface, &state.buffer) {
                surface.attach(Some(buffer), 0, 0);
                surface.damage(0, 0, CLIENT_SIZE.0, CLIENT_SIZE.1);
                surface.commit();
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for ClientState {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
            && capabilities.contains(wl_seat::Capability::Pointer)
            && state.pointer.is_none()
        {
            state.pointer = Some(seat.get_pointer(handle, ()));
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for ClientState {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let seen = match event {
            wl_pointer::Event::Enter { .. } => Seen::Enter,
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(button_state),
                ..
            } => Seen::Button(button, button_state == wl_pointer::ButtonState::Pressed),
            _ => return,
        };
        state.seen.lock().unwrap_or_else(PoisonError::into_inner).push(seen);
    }
}

/// The objects whose events the client does not read.
macro_rules! ignore_events {
    ($($interface:ty),*) => {
        $(
            impl Dispatch<$interface, ()> for ClientState {
                fn event(
                    _: &mut Self,
                    _: &$interface,
                    _: <$interface as wayland_client::Proxy>::Event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                }
            }
        )*
    };
}

ignore_events!(
    wl_compositor::WlCompositor,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_buffer::WlBuffer,
    wl_surface::WlSurface,
    xdg_toplevel::XdgToplevel
);
