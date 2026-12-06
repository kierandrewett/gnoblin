//! The KDL front end of `config.kdl`.
//!
//! One call, [`load`], reads a file and everything it includes and returns one merged tree whose every node still knows the
//! file, line and column it was written at:
//!
//! 1. Each file is parsed with spans ([`ast`]). A node with a block takes no properties and one argument at most, its key.
//! 2. `include` lines are expanded in place: paths, globs, optional files, cycles ([`load`]).
//! 3. Key chords in node names and key arguments are put in one written form ([`chord`]).
//! 4. The nodes are applied in the order they are written, includes expanded, to one tree (`merge`): a leaf replaces, a block
//!    merges child by child. The syntax decides, except where the caller names the schema's collections
//!    ([`Options::collections`]), whose entries are one whichever form wrote them, and its core sections ([`Options::core`]),
//!    which have no plugin shorthand (`name true` for `name { enabled true }`).
//!
//! This crate knows no setting. What a section means, and how a tree becomes the configuration document, is
//! `gnoblin-config`'s; what a plugin section does is the plugin host's, and [`plugins`] reads the keys of it that are the
//! host's. They share this crate so that `gnoblinctl config validate` offline and the running session read one document.
//!
//! # The one deviation from KDL 2.0
//!
//! KDL 2.0 writes booleans `#true` and `#false` and refuses the bare words. `config.kdl` is written by hand, so a bare `true` or
//! `false` that is a whole argument or property value is accepted: before parsing, it is put in quotes (`flags`) and the tree
//! records that it was bare ([`Scalar::Bare`]); a quoted `"true"` is a string and is never cast. Wherever a boolean is
//! expected, [`Scalar::flag`] accepts `#true`, `#false` and the bare words and refuses anything else. The casting points are
//! every boolean of a core section (the schema's), the reserved keys of a plugin section (`enabled`, `isolate`, `watch`) and
//! `include`'s `optional`. A setting a plugin owns is a boolean for the typed `Config` of the plugin host (phase 2), which
//! checks it against the type the plugin declares. Strings, raw strings, comments, node names and property
//! names are never rewritten, and every span points at the file as written.

pub mod ast;
pub mod chord;
pub mod diagnostic;
mod flags;
pub mod glob;
mod load;
mod merge;
pub mod plugins;
pub mod source;

pub use ast::{Arg, Node, Prop, Scalar};
pub use diagnostic::{Diagnostic, Severity};
pub use load::{Loaded, MAX_INCLUDE_DEPTH, Options, WatchSet, lexically, load, load_opened, open};
pub use merge::{Collection, Collections, no_collections};
pub use plugins::{
    BUNDLED, OPT_IN, PluginEntry, PluginSection, PluginSet, REMOVED_KEYS, RESERVED_KEYS, is_enabled, property_key,
    read_sections,
};
pub use source::{FileId, Position, Sources, Span};
