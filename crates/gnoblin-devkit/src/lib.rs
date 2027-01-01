//! The Gnoblin devkit: a developer viewer for a nested Gnoblin session, after mutter's devkit (`mutter --devkit`).
//!
//! It starts a headless `gnoblin` session of its own and is that session's display: each output's frames come to it over
//! the devkit link, a socket pair the session inherits ([`display`]), and it shows each output in a window of the desktop
//! it runs on, sends the pointer, keyboard, scroll and touch input of that window back over the same link, and has a menu
//! of session actions in each window's title bar: add, remove and resize outputs, grab the host's shortcuts, launch a
//! command in the session, switch plugins on and off in `config.kdl`, reload the configuration, take a screenshot and
//! read the session's log. It shows only sessions it starts: a session started otherwise has no devkit link.
//!
//! Besides the link, it is a client of the session, like `gnoblinctl`: every action goes through the IPC
//! (`gnoblin-client`) and `config.kdl`. The compositor draws nothing for it. The devkit draws its own window with egui.
//!
//! The library is the devkit without its window, which is what the integration tests drive:
//!
//! - [`launch`]: start a headless session in a private runtime directory with a private D-Bus bus and the devkit link.
//! - [`display`]: the devkit's end of the link: each output's frames, and the input sent back.
//! - [`chords`]: the key chords the *Send keys* menu sends to the session.
//! - [`link`]: the IPC connection and every action the menu has.
//! - [`plugins`]: a plugin's switch as an edit of `config.kdl`.
//! - [`switches`]: the plugin menu's rows, in alphabetical order, and their switches from pending to applied or failed.
//! - [`renderer`]: which renderer the session draws with: what `config.kdl` says, or what the devkit is asked for.
//! - [`stats`]: the stats overlay's numbers: each output's recent frames, the devkit's and the session's CPU, and what
//!   the overlay keeps between runs.
//! - [`layout`]: the overlay's panels and its six slots, and which panel is shown in which.
//! - [`figures`]: the newer panels' figures: GPU memory, the focused window, the host GPU, leaks, the log's tail.
//! - [`status`]: the session's configuration (its file, revision and problems) and its plugins, for the stats overlay.

// The component the devkit's own lines log under; the binary installs the log (`gnoblin_log::init`).
gnoblin_log::logger!(log = "devkit");

pub mod chords;
pub mod display;
pub mod figures;
pub mod launch;
pub mod layout;
pub mod link;
pub mod plugins;
pub mod renderer;
pub mod stats;
pub mod status;
pub mod switches;
