//! Plugin sections: a plugin is enabled and located in the top-level block that carries its name.
//!
//! ```kdl
//! // A bundled plugin is on until its section says otherwise.
//! overview false
//!
//! // A section with settings. The plugin reads its own keys; the reserved ones below belong to the host.
//! dwindle {
//!     ratio 0.6
//! }
//!
//! // A plugin that is not bundled is on when its section exists.
//! firefox-rules true
//! clock-sync {
//!     command "uv run clock_sync.py"
//!     isolate true              // run it in a child process
//! }
//! my-tiler {
//!     path "~/dev/my-tiler/target/debug/libmy_tiler.so"
//! }
//! ```
//!
//! Every top-level node that is not a core section is a plugin section named after its plugin. A section is a block, or a leaf
//! with one boolean, which stands for `name { enabled <boolean> }`. Inside a block, four keys are the host's and every other key
//! is the plugin's:
//!
//! | Key       | Value  | Meaning                                                        |
//! | --------- | ------ | -------------------------------------------------------------- |
//! | `enabled` | bool   | `false` turns the plugin off, `true` turns it on               |
//! | `path`    | string | the file to load instead of searching for the plugin           |
//! | `command` | string | the program of a plugin that runs as one                       |
//! | `isolate` | bool   | run the plugin in a child process                              |
//!
//! The host watches every enabled plugin's file and reloads the plugin when it changes, so no key asks for that. `watch`, which
//! once did, is a removed key ([`REMOVED_KEYS`]): a section that still writes it gets a warning that names it, and the line is
//! dropped, so the plugin never reads it as its own.
//!
//! Whether a plugin is on: a [`BUNDLED`] plugin is on unless its section says `enabled false`; any other plugin is on when it
//! has a section, unless that says `enabled false`. See [`is_enabled`].
//!
//! [`PluginSet`] is every plugin the session knows of, in load order: the bundled plugins that have no section first, in their
//! bundled order, then every plugin that has a section, in the order the sections were first written. A plugin later in the
//! order wins a conflict with an earlier one, so a plugin the user configured wins over a bundled default.
//!
//! Nothing here loads a plugin. The sections are read and checked, so a mistake in one is a message with a file and a line, and
//! the host that loads the plugins reads the same values. This crate knows no core section, so the caller passes their names.

use crate::ast::{Node, Scalar};
use crate::diagnostic::Diagnostic;
use crate::source::Span;

/// The plugins that ship with Gnoblin and are on without a section, in their load order. Each is a crate under `plugins/` in the
/// source tree, installed in `<libdir>/gnoblin/plugins/` (`cargo xtask dist`, `cargo xtask stage`); `name false` turns one off.
/// A name here must not be a core section of `config.kdl` (`workspaces` and `notifications` are).
pub const BUNDLED: &[&str] = &[
    "workspace-switcher",
    "window-frames",
    "window-menu",
    "window-state",
    "alerts",
    "pointer-drags",
    "workspace-slide",
    "launcher",
    "notification-toasts",
    "system-dialogs",
    "lock-screen",
    "media-keys",
];

/// The keys of a plugin section that the host reads. Every other key belongs to the plugin, except a [removed](REMOVED_KEYS) one.
pub const RESERVED_KEYS: &[&str] = &["enabled", "path", "command", "isolate"];

/// The reserved keys whose value is a boolean.
pub const FLAG_KEYS: &[&str] = &["enabled", "isolate"];

/// The keys the host once read and reads no more. One in a section is a warning that names it, and the line is dropped: it is
/// neither the host's nor the plugin's. `watch`: every enabled plugin's file is watched now, whatever its section says.
pub const REMOVED_KEYS: &[&str] = &["watch"];

/// One plugin section, read.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginSection {
    /// The plugin's name: the name of the node.
    pub name: String,
    /// Where the section is written: the place of the node that wrote it last, when several files wrote it.
    pub span: Span,
    /// `enabled`.
    pub enabled: Option<bool>,
    /// `path`: the file to use instead of searching, as written.
    pub path: Option<String>,
    /// `command`: the program of a plugin that runs as one, as written.
    pub command: Option<String>,
    /// `isolate`: run it in a child process.
    pub isolate: Option<bool>,
    /// The plugin's own keys (every child that is not the host's), as one text that leaves out where they are written: two
    /// readings of the section compare equal when its settings did not change, whatever moved around them.
    pub settings: String,
}

impl PluginSection {
    /// Whether the section leaves the plugin on: it does unless it says `enabled false`.
    #[must_use]
    pub fn is_on(&self) -> bool {
        self.enabled != Some(false)
    }
}

/// Whether the plugin `name` is on, given the section that names it (if any) and the list of bundled plugins.
///
/// A bundled plugin is on unless its section says `enabled false`. A plugin that is not bundled is on when it has a section
/// that does not say `enabled false`.
#[must_use]
pub fn is_enabled(name: &str, section: Option<&PluginSection>, bundled: &[&str]) -> bool {
    if bundled.contains(&name) {
        section.is_none_or(PluginSection::is_on)
    } else {
        section.is_some_and(PluginSection::is_on)
    }
}

/// One plugin of a [`PluginSet`]: its name, whether it is on, and the load keys of its section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginEntry {
    /// The plugin's name.
    pub name: String,
    /// Whether the plugin is on ([`is_enabled`]).
    pub enabled: bool,
    /// Whether it ships with Gnoblin ([`BUNDLED`]).
    pub bundled: bool,
    /// Whether `config.kdl` has a section for it.
    pub configured: bool,
    /// `path`, as written.
    pub path: Option<String>,
    /// `command`, as written.
    pub command: Option<String>,
    /// `isolate`, `false` when the section does not say.
    pub isolate: bool,
    /// The plugin's own keys, as [`PluginSection::settings`] has them; empty without a section. An edit of them is an edit of
    /// the entry, so a plugin that failed loads again when the user edits any of its settings.
    pub settings: String,
}

impl PluginEntry {
    fn from_section(section: &PluginSection, bundled: &[&str]) -> Self {
        Self {
            name: section.name.clone(),
            enabled: is_enabled(&section.name, Some(section), bundled),
            bundled: bundled.contains(&section.name.as_str()),
            configured: true,
            path: section.path.clone(),
            command: section.command.clone(),
            isolate: section.isolate == Some(true),
            settings: section.settings.clone(),
        }
    }

    fn bundled_default(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            enabled: true,
            bundled: true,
            configured: false,
            path: None,
            command: None,
            isolate: false,
            settings: String::new(),
        }
    }
}

/// Every plugin the session knows of, in load order: the bundled plugins with no section, in bundled order, then every plugin
/// with a section, in the order the sections were first written. A plugin that is off is in the set too, so the set lists what
/// could run; [`PluginSet::enabled`] is what does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginSet {
    plugins: Vec<PluginEntry>,
}

impl PluginSet {
    /// The set the sections `sections` (as [`read_sections`] gives them, in the order first written) make with the bundled plugins
    /// `bundled`. A name with two sections cannot happen after the merge; if it does, the first is kept.
    #[must_use]
    pub fn new(sections: &[PluginSection], bundled: &[&str]) -> Self {
        let mut plugins: Vec<PluginEntry> = bundled
            .iter()
            .filter(|name| !sections.iter().any(|section| section.name == **name))
            .map(|name| PluginEntry::bundled_default(name))
            .collect();
        for section in sections {
            if !plugins.iter().any(|plugin| plugin.name == section.name) {
                plugins.push(PluginEntry::from_section(section, bundled));
            }
        }
        Self { plugins }
    }

    /// Every plugin, in load order.
    #[must_use]
    pub fn plugins(&self) -> &[PluginEntry] {
        &self.plugins
    }

    /// The plugins that are on, in load order.
    pub fn enabled(&self) -> impl Iterator<Item = &PluginEntry> {
        self.plugins.iter().filter(|plugin| plugin.enabled)
    }

    /// The plugin called `name`, if the set has it.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&PluginEntry> {
        self.plugins.iter().find(|plugin| plugin.name == name)
    }
}

/// Whether `name` can be a plugin's: letters, digits, `-` and `_`.
#[must_use]
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-' || character == '_')
}

/// Reads every top-level node of the merged tree whose name is not in `core` as a plugin section, in the order they were first
/// written. A problem is pushed to `diagnostics`; a section with a problem is left out.
pub fn read_sections(nodes: &[Node], core: &[&str], diagnostics: &mut Vec<Diagnostic>) -> Vec<PluginSection> {
    nodes
        .iter()
        .filter(|node| !core.contains(&node.name.as_str()))
        .filter_map(|node| read_section(node, diagnostics))
        .collect()
}

fn read_section(node: &Node, diagnostics: &mut Vec<Diagnostic>) -> Option<PluginSection> {
    let mut found: Vec<Diagnostic> = Vec::new();
    let mut fail = |span: Span, message: String| found.push(Diagnostic::error(Some(span), message));
    if !valid_name(&node.name) {
        fail(
            node.span,
            format!(
                "`{}` is not a plugin name: a section that is not a core one is a plugin's, and a plugin name has letters, digits, `-` and `_`",
                node.name
            ),
        );
    }
    let mut section = PluginSection {
        name: node.name.clone(),
        span: node.span,
        enabled: None,
        path: None,
        command: None,
        isolate: None,
        settings: String::new(),
    };
    let Some(children) = &node.children else {
        // The shorthand: `overview false`.
        match (node.args.as_slice(), node.props.first()) {
            ([arg], None) => match arg.value.flag() {
                Ok(flag) => section.enabled = Some(flag),
                Err(message) => fail(arg.span, message),
            },
            _ => fail(
                node.span,
                format!(
                    "the plugin section `{name}` is a block, or a single true or false: write `{name} {{ … }}`, `{name} true` or `{name} false`",
                    name = node.name
                ),
            ),
        }
        let ok = found.is_empty();
        diagnostics.extend(found);
        return ok.then_some(section);
    };
    if let Some(arg) = node.args.first() {
        fail(
            arg.span,
            format!(
                "the plugin section `{}` takes no key; its settings go in the block",
                node.name
            ),
        );
    }
    if let Some(prop) = node.props.first() {
        fail(
            prop.span,
            "properties are not allowed on a block; write them as children".to_owned(),
        );
    }
    for child in children
        .iter()
        .filter(|child| REMOVED_KEYS.contains(&child.name.as_str()))
    {
        diagnostics.push(Diagnostic::warning(
            Some(child.span),
            format!(
                "`{key}` is a removed key of the plugin section `{name}`, and this line does nothing: every enabled plugin's file \
                 is watched and a changed file reloads the plugin; delete the line",
                key = child.name,
                name = node.name
            ),
        ));
    }
    for child in children
        .iter()
        .filter(|child| RESERVED_KEYS.contains(&child.name.as_str()))
    {
        let value = match (child.args.as_slice(), child.props.first(), &child.children) {
            ([arg], None, None) => &arg.value,
            _ => {
                fail(
                    child.span,
                    format!(
                        "`{name}` takes one value and nothing else, as in `{name} {example}`",
                        name = child.name,
                        example = example(&child.name)
                    ),
                );
                continue;
            }
        };
        let span = child.args[0].span;
        match child.name.as_str() {
            "enabled" => set_flag(&mut section.enabled, value, span, &mut fail),
            "isolate" => set_flag(&mut section.isolate, value, span, &mut fail),
            "path" => set_text(&mut section.path, "path", value, span, &mut fail),
            _ => set_text(&mut section.command, "command", value, span, &mut fail),
        }
    }
    for child in children.iter().filter(|child| {
        let key = child.name.as_str();
        !RESERVED_KEYS.contains(&key) && !REMOVED_KEYS.contains(&key)
    }) {
        write_settings(child, &mut section.settings);
    }
    let ok = found.is_empty();
    diagnostics.extend(found);
    ok.then_some(section)
}

/// Appends `node` and everything under it to `out` without the places they are written at, so an edit that only moves a setting
/// (a line added above the block) leaves the text as it was.
fn write_settings(node: &Node, out: &mut String) {
    use std::fmt::Write as _;
    let _ = write!(out, "{:?}", node.name);
    if let Some(ty) = &node.ty {
        let _ = write!(out, "({ty:?})");
    }
    for arg in &node.args {
        let _ = write!(out, " {:?}{:?}", arg.ty, arg.value);
    }
    for prop in &node.props {
        let _ = write!(out, " {:?}={:?}{:?}", prop.name, prop.ty, prop.value);
    }
    if let Some(children) = &node.children {
        out.push('{');
        for child in children {
            write_settings(child, out);
        }
        out.push('}');
    }
    out.push(';');
}

fn example(key: &str) -> &'static str {
    match key {
        "path" => "\"~/dev/my-plugin/libmy_plugin.so\"",
        "command" => "\"uv run plugin.py\"",
        _ => "true",
    }
}

fn set_flag(slot: &mut Option<bool>, value: &Scalar, span: Span, fail: &mut impl FnMut(Span, String)) {
    match value.flag() {
        Ok(flag) => *slot = Some(flag),
        Err(message) => fail(span, message),
    }
}

fn set_text(slot: &mut Option<String>, key: &str, value: &Scalar, span: Span, fail: &mut impl FnMut(Span, String)) {
    match value {
        Scalar::Str(text) if !text.is_empty() => *slot = Some(text.clone()),
        _ => fail(span, format!("`{key}` must be a non-empty string")),
    }
}
