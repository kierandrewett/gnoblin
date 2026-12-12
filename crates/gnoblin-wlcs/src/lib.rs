//! The wlcs integration for the Rust compositor.
//!
//! [wlcs](https://github.com/canonical/wlcs) is Canonical's Wayland Conformance Suite. It does not start a
//! compositor itself: it loads a shared library that exports `wlcs_server_integration`, and that library starts the
//! compositor under test, hands out client connections and injects input. This crate is that library for Gnoblin,
//! `libgnoblin_wlcs.so`, run as `wlcs libgnoblin_wlcs.so` (`scripts/wlcs.sh` builds and runs both).
//!
//! # What runs
//!
//! Each wlcs test gets a [`ConformanceSession`]: the shipped `gnoblin` binary as the compositor role, in a process of its own
//! on the headless backend, with a `config.kdl` the harness writes. That file enables the bundled plugins that manage windows
//! (`pointer-drags`, `window-state`) and the harness's own plugin (`plugin/`), and turns every other bundled plugin off, so
//! the suite tests the window management a user's session ships with. Clients connect to the session's socket, input goes
//! through the remote desktop path (an EI client the session granted), and `position_window_absolute` asks the harness's
//! plugin to move the window, on the test client's own connection. Every call returns once the plugins have answered it, so
//! what a test observes is the behaviour a real client sees, not a double of it.
//!
//! # Layout
//!
//! - [`harness`] is safe Rust: the session, its process and the fake devices.
//! - `ffi` is the C ABI over it and holds every `unsafe` block of the crate.
//! - `plugin/` is the harness's plugin, a crate of its own (`gnoblin-wlcs-plugin`), and `protocol/wlcs-harness.xml` the protocol
//!   it serves.
//!
//! wlcs is GPL-2.0 and is built and run by the script, never linked or shipped by this repository.

mod ffi;
pub mod harness;

pub use ffi::extensions;
pub use harness::{BUILD_DIR_VARIABLE, ConformanceSession, Injector, TouchPhase};
