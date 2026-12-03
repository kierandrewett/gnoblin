//! The Gnoblin configuration document: what a setting means, and what to do when
//! one is wrong.
//!
//! A document arrives as a neutral tree ([`Value`]): the document a shell commits, or `config.kdl` and the files it includes,
//! which [`kdl`] reads and lowers. This crate validates that tree into a typed [`Config`], merges layered documents, keeps
//! what it can when a section is broken, and stores the accepted document so a broken edit cannot cost the session its
//! settings.
//!
//! # One declaration per setting
//!
//! The typed document, its enums, the per-field validators, the
//! settings catalogue and the reference tables all come from
//! `schema/config.toml` at build time: [`generated`] is its `OUT_DIR` output,
//! compiled here with `include!`, and `cargo xtask gen-config` writes the
//! human-readable outputs into a gitignored directory. Nothing generated is
//! committed, so a clean checkout builds with plain `cargo build` and there is no
//! checked-in copy to drift. What the schema cannot express stays hand-written in
//! [`hooks`]: the cross-field rules, which the schema names and the generator
//! calls.
//!
//! # Failure modes first
//!
//! 1. **An invalid section poisons the whole file.** [`salvage`] drops the
//!    sections that hold a problem, keeps the rest and reports every one.
//! 2. **A torn write of the last-good document.** [`Store`] writes a temporary
//!    file, syncs it, renames it and syncs the directory; a truncated file is
//!    refused with a reason.
//! 3. **Two files disagree about precedence.** [`merge_layers`] takes layers in
//!    load order and the last one wins.
//! 4. **An old spelling lingers.** A setting has one spelling per value; anything else is refused with the accepted
//!    values, as [`EnumSpec::expected`] lists them.
//! 5. **A second problem hides behind the first.** [`Config::from_value`] collects
//!    problems and returns one [`Report`].
//! 6. **A last-good document from an older schema.** Re-validated on load and
//!    refused with the problem.
//! 7. **A last-good document belongs to another config path.** The envelope
//!    records its source path and a mismatch is refused.
//! 8. **An unknown key is reported without a usable hint.** Every problem names
//!    its dotted path and the accepted values, generated from the schema.
//! 9. **The tree cannot be walked.** A tree nested past the depth limit, or
//!    holding a non-finite number, is refused at the root.
//! 10. **The stored document is readable by another user.** `0700` directory,
//!     `0600` file, owned by this user, or the load refuses.
//! 11. **The config path depends on who asked.** One [`locate`] answers with one
//!     order and one file name: a `config.kdl` is preferred over the shell's file, and only without one does shell
//!     discovery select the file.
//! 12. **A removed setting reads as a typo.** There are no removed settings to map: Gnoblin keeps no aliases for old keys,
//!     so a key that is not in the schema is an unknown key, with a suggestion when one is close.
//! 13. **Generated and hand-written validators disagree.** `tests/catalogue.rs`
//!     re-reads the catalogue: every default is inside its own range and the hooks the schema lists are the hooks that
//!     exist.
//!
//! Four sections are carried but not interpreted: `keybindings`, `portals`, `animations` and `plugin-sections`, where
//! `config.kdl` keeps the sections that belong to plugins.

/// Accent and colour rules for the `appearance` table.
pub mod appearance;
/// What a running session does when a setting changes: applied live, read at start, or unused.
pub mod apply;
/// Which autostart entries start, and the keyring conflict rule both runtime roles apply.
pub mod autostart;
/// The typed configuration document and the salvage that keeps its valid sections.
pub mod document;
/// The validation engine: reads one setting and reports the diagnostic for a wrong one.
pub mod engine;
/// Cross-field rules that the schema cannot declare.
pub mod hooks;
/// `config.kdl`: the KDL front end's tree lowered to the document, with the place every value was written.
pub mod kdl;
/// The `keyring` section: whether Gnoblin runs its built-in keyring.
pub mod keyring;
/// The last-good store: the last accepted document, kept on disk.
pub mod last_good;
/// Decides which file is the configuration, and in what search order.
pub mod locate;
/// The `logging` section, read before the log subscriber is installed.
mod logging;
/// Layered documents: how several files become one.
pub mod merge;
/// Shared shapes that the generated and hand-written code both name.
pub mod model;
/// The `notifications` section: when Gnoblin claims the notification name.
pub mod notifications;
/// The compositor settings a configuration observer sets by key: every key, its value kind, default and encoding.
pub mod observer;
/// A shell that owns some keys of the document: laying them over the document in force and taking back what an earlier commit set.
pub mod patch;
/// Dotted paths that name a setting in diagnostics.
pub mod path;
/// Validation problems and the report that carries all of them.
pub mod problem;
/// The neutral value tree that the shell hands over.
pub mod value;

/// The document, generated from `schema/config.toml` by `build.rs`.
#[allow(clippy::all, clippy::pedantic, missing_docs)]
pub mod generated {
    include!(concat!(env!("OUT_DIR"), "/generated.rs"));
}

/// The enabled autostart entries of a document, and the rule against a second keyring daemon.
pub use autostart::{enabled_autostart, keyring_conflict};
/// The typed document, the sections it carries, and the salvage that keeps valid sections.
pub use document::{CARRIED_SECTIONS, Config, Salvaged, TOP_LEVEL_KEYS, salvage};
/// Generated enums and settings, all from `schema/config.toml`.
pub use generated::{
    AccelProfile, Accessibility, Appearance, Auth, Autostart, AutostartEntry, AutostartWhen, BackendChoice, Blur,
    BounceKeys, CaptureSecureTreatment, CaptureSettings, ClickMethod, ColorScheme, ColourFilter, Compat, CompatCapture,
    Compositor, Cursor, CursorProvider, DeviceAccelProfile, DialogButtonLayout, Dialogs, DialogsFont, DialogsStyle,
    ENUM_SPECS, FocusMode, FocusNewWindows, Gesture, GestureDirection, GestureKind, GesturePoint, Handedness, Input,
    InputSource, InputSourceType, InputSources, Keyboard, KeyringConfig, LayerShell, Location, LocationAccuracy,
    LogConsole, Logging, Monitors, Mouse, MouseKeys, NestedDecorations, NotificationServer, Notifications, PadButton,
    PadButtonAction, PointingStick, Protocol, Protocols, RendererChoice, ScrollMethod, Shortcut, ShortcutTrigger,
    Shortcuts, SlowKeys, StickyKeys, Stylus, StylusAction, StylusEraserMode, Tablet, TabletMapping, TapButtonMap,
    TitlebarAction, ToggleKeys, Touchpad, Trackball, VisualAccessibility, VisualBellType, WindowManagement, Workspace,
    Xwayland, XwaylandExtension,
};
/// The output section, and every collection of the document by path.
pub use generated::{Output, OutputPosition, OutputTransform, Outputs, SHAPES};
/// The built-in keyring rule: from the environment, from a document, or from the last accepted file.
pub use keyring::{
    keyring_enabled_from_document, keyring_enabled_from_environment, keyring_enabled_from_store,
    last_good_keyring_enabled_from_environment,
};
/// The last-good store, its on-disk format version and its load result.
pub use last_good::{FORMAT, Resolution, Status, Store, StoreError, StoredDocument};
/// Config path lookup: the located path, the tier that chose it, and the environment the lookup reads.
pub use locate::{ConfigPath, Environment, Language, LocateError, Tier, locate, locate_shell};
/// Reads the `logging` section from the environment before the subscriber exists.
pub use logging::{logging_from_environment, logging_in};
/// Merges layered documents into one, last layer wins.
pub use merge::{merge, merge_layers};
/// Shared model types: enum specs, settings and their kinds.
pub use model::{Default, EnumSpec, Inherit, Kind, Setting, SettingEnum, Shape, ShapeKind};
/// `notifications.server`: from a document, or from the last accepted file.
pub use notifications::{last_good_notification_server_from_environment, notification_server_from_document};
/// Dotted path and segment types used in diagnostics.
pub use path::{Path, Segment};
/// Validation problems, their fault class and the report that holds them.
pub use problem::{Fault, Problem, Report};
/// The value tree type and the depth limit it enforces.
pub use value::{MAX_DEPTH, Value};
