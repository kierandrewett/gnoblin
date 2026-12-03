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
//! firefox-rules {
//!     watch true                // reload it when the file changes
//! }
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
//! with one boolean, which stands for `name { enabled <boolean> }`. Inside a block, five keys are the host's and every other key
//! is the plugin's:
//!
//! | Key       | Value  | Meaning                                                        |
//! | --------- | ------ | -------------------------------------------------------------- |
//! | `enabled` | bool   | `false` turns the plugin off, `true` turns it on               |
//! | `path`    | string | the file to load instead of searching for the plugin           |
//! | `command` | string | the program of a plugin that runs as one                       |
//! | `isolate` | bool   | run the plugin in a child process                              |
//! | `watch`   | bool   | reload the plugin when its artifact or a source file changes   |
//!
//! Whether a plugin is on: a [`BUNDLED`] plugin is on unless its section says `enabled false`; any other plugin is on when it
//! has a section, unless that says `enabled false`. See [`is_enabled`].
//!
//! Nothing here loads a plugin. The sections are read and checked, so a mistake in one is a message with a file and a line, and
//! the host that loads the plugins reads the same values. This crate knows no core section, so the caller passes their names.

use crate::ast::{Node, Scalar};
use crate::diagnostic::Diagnostic;
use crate::source::Span;

/// The plugins that ship with Gnoblin and are on without a section. Empty until the stock plugins are bundled.
pub const BUNDLED: &[&str] = &[];

/// The keys of a plugin section that the host reads. Every other key belongs to the plugin.
pub const RESERVED_KEYS: &[&str] = &["enabled", "path", "command", "isolate", "watch"];

/// The reserved keys whose value is a boolean.
pub const FLAG_KEYS: &[&str] = &["enabled", "isolate", "watch"];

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
    /// `watch`: reload when the artifact or a source file changes.
    pub watch: Option<bool>,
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
        watch: None,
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
            "watch" => set_flag(&mut section.watch, value, span, &mut fail),
            "path" => set_text(&mut section.path, "path", value, span, &mut fail),
            _ => set_text(&mut section.command, "command", value, span, &mut fail),
        }
    }
    let ok = found.is_empty();
    diagnostics.extend(found);
    ok.then_some(section)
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
