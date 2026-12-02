//! The KDL front end of `config.kdl`.
//!
//! One call, [`load`], reads a file and everything it includes and returns one merged tree whose every node still knows the
//! file, line and column it was written at:
//!
//! 1. Each file is parsed with spans ([`ast`]).
//! 2. `include` lines are expanded in place: paths, globs, optional files, cycles ([`load`]).
//! 3. Key chords in node names and key arguments are put in one written form ([`chord`]).
//! 4. The nodes are merged by their syntax alone ([`merge`]), `stock` in the `plugins` block having expanded first
//!    ([`plugins`]).
//!
//! This crate knows no setting. What a section means, and how a tree becomes the configuration document, is
//! `gnoblin-config`'s; what `plugins` entries do is the plugin host's. They share this crate so that `gnoblinctl config
//! validate` offline, the running session and shell discovery read one document.

pub mod ast;
pub mod chord;
pub mod diagnostic;
pub mod glob;
mod load;
pub mod merge;
pub mod plugins;
pub mod source;

pub use ast::{Arg, Node, Prop, Scalar};
pub use diagnostic::{Diagnostic, Severity};
pub use load::{Loaded, MAX_INCLUDE_DEPTH, Options, WatchDirectory, WatchSet, load};
pub use merge::Removal;
pub use plugins::{PluginEntry, Plugins, Restart, STOCK_PLUGINS};
pub use source::{FileId, Position, Sources, Span};
