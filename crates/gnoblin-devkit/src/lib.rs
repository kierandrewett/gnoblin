//! The Gnoblin devkit: a developer viewer for a nested Gnoblin session, after mutter's devkit (`mutter --devkit`).
//!
//! It starts a headless `gnoblin` session of its own (or attaches to a running one), shows each output in a window of the
//! desktop it runs on through a PipeWire screen cast, sends the pointer, keyboard, scroll and touch input of that window
//! to the session through EIS, and has a menu of session actions in each window's title bar: add, remove and resize
//! outputs, grab the host's shortcuts, launch a command in the session, switch plugins on and off in `config.kdl`,
//! reload the configuration, take a screenshot and read the session's log.
//!
//! It is a client of the session, like `gnoblinctl`: everything goes through the IPC (`gnoblin-client`), the screen cast
//! and the EIS socket the IPC hands out, and `config.kdl`. The compositor draws nothing for it. The devkit draws its own
//! window with egui.
//!
//! The library is the devkit without its window, which is what the integration tests drive:
//!
//! - [`launch`]: start a headless session in a private runtime directory with a private D-Bus bus, or attach to one.
//! - [`link`]: the IPC connection and every action the menu has.
//! - [`input`]: the EI sender.
//! - [`stream`]: the PipeWire consumer of one output's cast.
//! - [`plugins`]: a plugin's switch as an edit of `config.kdl`.
//! - [`switches`]: the plugin menu's rows, in alphabetical order, and their switches from pending to applied or failed.
//! - [`renderer`]: which renderer the session draws with: what `config.kdl` says, or what the devkit is asked for.
//! - [`stats`]: the stats overlay's numbers: each output's recent frames, the devkit's and the session's CPU, and the
//!   overlay's corner and detail.
//! - [`status`]: the session's configuration (its file, revision and problems) and its plugins, for the stats overlay.

// The component the devkit's own lines log under; the binary installs the log (`gnoblin_log::init`).
gnoblin_log::logger!(log = "devkit");

pub mod input;
pub mod launch;
pub mod link;
pub mod plugins;
pub mod renderer;
pub mod stats;
pub mod status;
pub mod stream;
pub mod switches;
