//! `gnoblin-devkit`: a developer viewer for a nested Gnoblin session, after mutter's devkit (`mutter --devkit`).
//!
//! ```text
//! gnoblin-devkit [--gnoblin PATH] [--config FILE] [--renderer auto|gles|vulkan|software] [--size WxH] [--scale S]
//!               [-- COMMAND...]
//! gnoblin-devkit --attach IPC_SOCKET [--wayland SOCKET] [--config FILE]
//! ```
//!
//! It starts a headless `gnoblin` session of its own ([`gnoblin_devkit::launch`]) or attaches to a running one, and shows
//! each of the session's outputs in a window of the desktop it runs on: one window per output, the output's screen cast
//! drawn at the output's logical size, the window's pointer and the host keyboard's evdev keys sent to the session
//! through EIS, and a menu of session actions in the window's own title bar. Resizing a window resizes its output.
//! Closing an output's window removes that output; closing the first window ends the devkit and the session it started.
//! A TERM, INT or HUP ends the session it started too ([`gnoblin_devkit::launch::stop_sessions_on_signals`]).
//!
//! The session draws with what its `config.kdl` says (`compositor.renderer`; `auto` is software on the headless
//! backend), or with what `--renderer` and the *Renderer* menu ask ([`gnoblin_devkit::renderer`]): `auto` is GLES on
//! the GPU, then Vulkan, then software.
//!
//! # The window stack
//!
//! Gnoblin draws no UI, so the devkit is a separate application with a third-party UI stack of its own: eframe (egui on
//! winit, drawn with OpenGL through glow and EGL). It was chosen over the alternatives for a window on a GNOME desktop:
//!
//! - it is the toolkit the root workspace already pins (egui 0.37), so the title bar and its menu are ordinary egui code;
//! - winit gives real host windows (one egui viewport per output), the desktop's interactive move and resize for the title
//!   bar the devkit draws, fractional scale, cursors and text input, which a hand-written Wayland client would have to
//!   re-implement;
//! - EGL and libwayland are loaded at run time, so the build links nothing new and needs no system development files
//!   (GTK 4, what mutter's devkit uses, needs `gtk4` development files the build boxes do not have);
//! - the glow renderer is a small GL stack for what the devkit draws (a textured quad per output and a title bar); the
//!   `wgpu` renderer would be a second GPU stack for the same.
//!
//! What winit does not offer, the devkit does on winit's own `wl_display` ([`host`]): raw evdev keys (egui has no Super
//! key and maps keys through a layout) and the keyboard-shortcuts inhibitor behind *Grab input*. Each output's cast is
//! drawn from a GL texture of its own ([`texture`]): the session's `BGRx` bytes are uploaded as they are and read through a
//! channel swizzle, where egui's own textures would take a conversion of every pixel first.
//!
//! winit loads libwayland (`wayland-backend`'s `client_system` feature), and Cargo unifies features across a workspace,
//! so the devkit is a workspace of its own (its `Cargo.toml`): in the root workspace that feature would switch every
//! crate's Wayland client, the nested backend's among them, to libwayland.
//!
//! Exit codes: 0 when the window closed, 1 when the session or the window could not start, 2 for a usage error.

mod app;
mod egl;
mod host;
mod panel;
mod style;
mod texture;
mod worker;

// The component the window's own lines log under (`app.rs`); the library has the same one.
gnoblin_log::logger!(log = "devkit");

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use gnoblin_devkit::launch::{self, LaunchOptions, NestedSession, WAYLAND_SOCKET_NAME};
use gnoblin_devkit::link::{DevkitLink, DevkitOutput};
use gnoblin_devkit::plugins;
use gnoblin_devkit::renderer::RendererChoice;

/// How long the session may take to publish its first output.
const OUTPUT_PATIENCE: Duration = Duration::from_secs(20);

/// The size of the first output of a started session, in pixels, when `--size` is not given.
const DEFAULT_SIZE: (u32, u32) = (1280, 800);

/// The smallest and largest output scale, in percent: what `output.add` takes.
const SCALE_RANGE: std::ops::RangeInclusive<u32> = 50..=400;

/// The largest output side, in pixels: what `output.add` takes.
pub(crate) const MAX_SIDE: u32 = 8192;

/// What the command line asks for.
#[derive(Debug)]
struct Arguments {
    gnoblin: Option<PathBuf>,
    config: Option<PathBuf>,
    attach: Option<PathBuf>,
    wayland: Option<PathBuf>,
    renderer: RendererChoice,
    size: (u32, u32),
    scale_percent: u32,
    command: Vec<OsString>,
}

/// What the devkit started its session with, to start it again with another renderer (the *Renderer* menu).
#[derive(Clone, Debug)]
pub(crate) struct SessionPlan {
    /// How the session was started (its renderer is set from `choice` at each start).
    pub options: LaunchOptions,
    /// The renderer asked for.
    pub choice: RendererChoice,
    /// The command run in it once it served, as a shell line.
    pub command: Option<String>,
}

fn cli() -> clap::Command {
    use clap::{Arg, ArgAction, value_parser};
    clap::Command::new("gnoblin-devkit")
        .version(env!("CARGO_PKG_VERSION"))
        .about("A developer viewer for a nested Gnoblin session: a window per output, input through EIS, session actions.")
        .arg(
            Arg::new("gnoblin")
                .long("gnoblin")
                .value_name("PATH")
                .value_parser(value_parser!(PathBuf))
                .help("The gnoblin launcher to start (default: beside gnoblin-devkit, else on PATH)"),
        )
        .arg(
            Arg::new("config")
                .long("config")
                .value_name("FILE")
                .value_parser(value_parser!(PathBuf))
                .help("The config.kdl the session reads and plugin switches edit (default: devkit.kdl in the Gnoblin configuration directory, which includes config.kdl)"),
        )
        .arg(
            Arg::new("attach")
                .long("attach")
                .value_name("IPC_SOCKET")
                .value_parser(value_parser!(PathBuf))
                .conflicts_with_all(["gnoblin", "size", "scale"])
                .help("Show a running session, served at IPC_SOCKET, instead of starting one"),
        )
        .arg(
            Arg::new("wayland")
                .long("wayland")
                .value_name("SOCKET")
                .value_parser(value_parser!(PathBuf))
                .requires("attach")
                .help("The attached session's Wayland socket, for launched commands (default: gnoblin-wayland.sock beside IPC_SOCKET)"),
        )
        .arg(
            Arg::new("size")
                .long("size")
                .value_name("WxH")
                .value_parser(parse_size)
                .help("The first output's size in pixels (default: 1280x800)"),
        )
        .arg(
            Arg::new("renderer")
                .long("renderer")
                .value_name("RENDERER")
                .value_parser(RendererChoice::parse)
                .conflicts_with("attach")
                .help("What the session draws with: auto (GLES on the GPU, then Vulkan, then software), gles, vulkan or software (default: what config.kdl says)"),
        )
        .arg(
            Arg::new("scale")
                .long("scale")
                .value_name("S")
                .value_parser(parse_scale)
                .help("The first output's scale, 0.5 to 4 (default: 1)"),
        )
        .arg(
            Arg::new("command")
                .value_name("COMMAND")
                .num_args(1..)
                .last(true)
                .action(ArgAction::Append)
                .value_parser(value_parser!(OsString))
                .help("A program to run in the session once it serves"),
        )
}

/// `WxH` in pixels, each side 1 to [`MAX_SIDE`].
fn parse_size(text: &str) -> Result<(u32, u32), String> {
    let (width, height) = text
        .split_once(['x', 'X'])
        .ok_or_else(|| format!("`{text}` is not WIDTHxHEIGHT"))?;
    let side = |part: &str| {
        part.trim()
            .parse::<u32>()
            .ok()
            .filter(|side| (1..=MAX_SIDE).contains(side))
            .ok_or_else(|| format!("`{part}` is not a side of 1 to {MAX_SIDE} pixels"))
    };
    Ok((side(width)?, side(height)?))
}

/// A scale such as `1`, `1.25` or `2`, as percent within [`SCALE_RANGE`].
fn parse_scale(text: &str) -> Result<u32, String> {
    let scale: f64 = text.trim().parse().map_err(|_| format!("`{text}` is not a number"))?;
    let percent = gnoblin_devkit::link::percent(scale);
    if scale.is_finite() && SCALE_RANGE.contains(&percent) {
        Ok(percent)
    } else {
        Err(format!(
            "`{text}` is not a scale of {} to {}",
            f64::from(*SCALE_RANGE.start()) / 100.0,
            f64::from(*SCALE_RANGE.end()) / 100.0
        ))
    }
}

fn arguments(matches: &clap::ArgMatches) -> Arguments {
    Arguments {
        gnoblin: matches.get_one::<PathBuf>("gnoblin").cloned(),
        config: matches.get_one::<PathBuf>("config").cloned(),
        attach: matches.get_one::<PathBuf>("attach").cloned(),
        wayland: matches.get_one::<PathBuf>("wayland").cloned(),
        renderer: matches
            .get_one::<RendererChoice>("renderer")
            .copied()
            .unwrap_or_default(),
        size: matches.get_one::<(u32, u32)>("size").copied().unwrap_or(DEFAULT_SIZE),
        scale_percent: matches.get_one::<u32>("scale").copied().unwrap_or(100),
        command: matches
            .get_many::<OsString>("command")
            .map(|values| values.cloned().collect())
            .unwrap_or_default(),
    }
}

fn main() -> ExitCode {
    let matches = match cli().try_get_matches() {
        Ok(matches) => matches,
        Err(error) => {
            let _ = error.print();
            return if error.use_stderr() {
                ExitCode::from(2)
            } else {
                ExitCode::SUCCESS
            };
        }
    };
    // The devkit's own lines (the window's notes, the signal that stops its session) go to the console the session's
    // programs log on, filtered and formatted by the same `GNOBLIN_LOG` variables.
    let _log = gnoblin_log::init::init(
        gnoblin_log::ProcessRole::Devkit,
        &gnoblin_log::init::LogOptions::from_environment(&gnoblin_log::init::LogSettings::default()),
    );
    match run(arguments(&matches)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("gnoblin-devkit: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: Arguments) -> Result<(), String> {
    if let Err(error) = launch::stop_sessions_on_signals() {
        eprintln!("gnoblin-devkit: TERM, INT and HUP will not stop the session: {error}");
    }
    let environment = gnoblin_plugin_lookup::Environment::from_env();
    let command = (!arguments.command.is_empty()).then(|| shell_line(&arguments.command));
    let (session, plan, renderer) = match &arguments.attach {
        Some(ipc) => {
            let config = match &arguments.config {
                Some(config) => config.clone(),
                None => environment.config_file().ok_or(
                    "the session's config.kdl cannot be found (no XDG_CONFIG_HOME or HOME); name it with --config",
                )?,
            };
            let wayland = arguments
                .wayland
                .clone()
                .unwrap_or_else(|| ipc.parent().unwrap_or_else(|| Path::new("/")).join(WAYLAND_SOCKET_NAME));
            (NestedSession::attach(ipc.clone(), wayland, config), None, None)
        }
        None => {
            let gnoblin = find_gnoblin(arguments.gnoblin.as_deref())?;
            let config = match &arguments.config {
                Some(config) => config.clone(),
                None => {
                    let directory = environment.config_dir().ok_or(
                        "the Gnoblin configuration directory cannot be found (no XDG_CONFIG_HOME or HOME); name a file with --config",
                    )?;
                    plugins::devkit_config(&directory).map_err(|error| {
                        format!(
                            "{} could not be made: {error}",
                            directory.join(plugins::DEVKIT_CONFIG_NAME).display()
                        )
                    })?
                }
            };
            let plan = SessionPlan {
                options: LaunchOptions {
                    gnoblin,
                    config,
                    pipewire: None,
                    env: Vec::new(),
                    renderer: None,
                },
                choice: arguments.renderer,
                command: command.clone(),
            };
            let started = launch::start_with(&plan.options, plan.choice)?;
            for note in &started.notes {
                eprintln!("[devkit] {note}");
                started.session.log().push(format!("[devkit] {note}"));
            }
            (started.session, Some(plan), started.renderer)
        }
    };
    let size = (arguments.size, arguments.scale_percent);
    let (link, first) = open(&session, size, command.as_deref())?;
    app::run(session, link, &first, plan, renderer)
}

/// Connects to `session` and waits for its first output; drives a started session's first output at `size` (pixels
/// and scale in percent); runs `command` in it.
pub(crate) fn open(
    session: &NestedSession,
    size: ((u32, u32), u32),
    command: Option<&str>,
) -> Result<(DevkitLink, DevkitOutput), String> {
    let mut link =
        DevkitLink::connect(session.ipc(), session.config().to_path_buf()).map_err(|error| error.to_string())?;
    let first = link
        .wait_for("an output", OUTPUT_PATIENCE, |link| link.outputs().into_iter().next())
        .map_err(|error| error.to_string())?;
    let first = if session.is_owned() {
        size_first_output(&mut link, &first, size.0, size.1)?
    } else {
        first
    };
    if let Some(line) = command {
        session
            .launch(line)
            .map_err(|error| format!("`{line}` could not be run in the session: {error}"))?;
    }
    Ok((link, first))
}

/// Drives a started session's first output at `size` pixels and `scale_percent`, and waits until it has that mode.
fn size_first_output(
    link: &mut DevkitLink,
    first: &DevkitOutput,
    size: (u32, u32),
    scale_percent: u32,
) -> Result<DevkitOutput, String> {
    if first.pixels() == Some(size) && first.scale_percent() == scale_percent {
        return Ok(first.clone());
    }
    link.resize_output(first.object, size.0, size.1, scale_percent)
        .map_err(|error| error.to_string())?;
    let number = first.number;
    link.wait_for(
        &format!("a {}x{} mode on its first output", size.0, size.1),
        OUTPUT_PATIENCE,
        |link| {
            link.outputs()
                .into_iter()
                .find(|output| output.number == number && output.pixels() == Some(size))
        },
    )
    .map_err(|error| error.to_string())
}

/// The `gnoblin` launcher: `--gnoblin`, else `gnoblin` beside this executable (an install has both in `bin/`), else the
/// first `gnoblin` on `PATH`.
fn find_gnoblin(named: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = named {
        return Ok(path.to_path_buf());
    }
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("gnoblin")))
        .filter(|path| path.is_file());
    if let Some(path) = beside {
        return Ok(path);
    }
    std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .map(|dir| dir.join("gnoblin"))
        .find(|path| path.is_file())
        .ok_or_else(|| "no gnoblin launcher beside gnoblin-devkit or on PATH; name one with --gnoblin".to_owned())
}

/// The words of `-- COMMAND...` as one `sh -c` line, each word quoted.
fn shell_line(words: &[OsString]) -> String {
    words
        .iter()
        .map(|word| {
            let word = word.to_string_lossy();
            if !word.is_empty()
                && word
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%".contains(c))
            {
                word.into_owned()
            } else {
                format!("'{}'", word.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_scales_parse_within_the_ranges_output_add_takes() {
        assert_eq!(parse_size("1920x1080"), Ok((1920, 1080)));
        assert_eq!(parse_size("800X600"), Ok((800, 600)));
        assert!(parse_size("0x600").is_err());
        assert!(parse_size("9000x600").is_err());
        assert!(parse_size("1920").is_err());
        assert_eq!(parse_scale("1.25"), Ok(125));
        assert_eq!(parse_scale("2"), Ok(200));
        assert!(parse_scale("0.25").is_err());
        assert!(parse_scale("five").is_err());
    }

    #[test]
    fn a_command_line_quotes_what_the_shell_would_split() {
        let words = ["foot", "-e", "echo it's here", ""].map(OsString::from);
        assert_eq!(shell_line(&words), r"foot -e 'echo it'\''s here' ''");
    }

    #[test]
    fn the_command_line_parses_and_attach_excludes_starting() {
        let matches = cli()
            .try_get_matches_from([
                "gnoblin-devkit",
                "--size",
                "1024x768",
                "--scale",
                "1.5",
                "--",
                "foot",
                "-e",
                "top",
            ])
            .expect("parses");
        let parsed = arguments(&matches);
        assert_eq!(parsed.size, (1024, 768));
        assert_eq!(parsed.scale_percent, 150);
        assert_eq!(parsed.command, ["foot", "-e", "top"].map(OsString::from));
        assert_eq!(
            parsed.renderer,
            RendererChoice::Config,
            "no flag leaves it to config.kdl"
        );
        assert!(
            cli()
                .try_get_matches_from(["gnoblin-devkit", "--attach", "/run/x/ipc.sock", "--size", "800x600"])
                .is_err()
        );
        assert!(
            cli()
                .try_get_matches_from(["gnoblin-devkit", "--wayland", "/run/x/w.sock"])
                .is_err()
        );
    }

    #[test]
    fn the_renderer_flag_names_a_renderer_and_needs_a_started_session() {
        use gnoblin_devkit::renderer::Renderer;
        let parse = |value: &str| {
            cli()
                .try_get_matches_from(["gnoblin-devkit", "--renderer", value])
                .map(|matches| arguments(&matches).renderer)
        };
        assert_eq!(parse("auto").ok(), Some(RendererChoice::Auto));
        assert_eq!(parse("gles").ok(), Some(RendererChoice::Fixed(Renderer::Gles)));
        assert_eq!(parse("vulkan").ok(), Some(RendererChoice::Fixed(Renderer::Vulkan)));
        assert_eq!(parse("software").ok(), Some(RendererChoice::Fixed(Renderer::Software)));
        let refused = parse("metal").expect_err("not a renderer");
        assert!(
            refused.to_string().contains("auto, gles, vulkan or software"),
            "{refused}"
        );
        assert!(
            cli()
                .try_get_matches_from(["gnoblin-devkit", "--attach", "/run/x/ipc.sock", "--renderer", "gles"])
                .is_err(),
            "an attached session's renderer is its own"
        );
    }
}
