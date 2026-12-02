//! The `plugins` block: `stock` expands in place, and the merged block is read into its entries.
//!
//! ```kdl
//! plugins {
//!     stock                         // expands to the stock entries, in their fixed order
//!     overview remove=#true         // drop one stock plugin
//!     firefox-rules                 // found on the plugin path
//!     my-tiler path="~/dev/my-tiler/target/debug/libmy_tiler.so" watch=#true
//!     clock-sync {
//!         command "uv" "run" "clock_sync.py"
//!     }
//! }
//! ```
//!
//! Nothing here loads a plugin. The block is parsed, merged by the rules of [`crate::merge`] and checked, so a mistake in it
//! is a message with a file and a line today, and the host that loads the plugins reads the same entries.

use crate::ast::{Node, Prop, Scalar};
use crate::diagnostic::Diagnostic;
use crate::source::Span;

/// What `stock` stands for, in load order: the plugins of the stock set.
pub const STOCK_PLUGINS: &[&str] = &[
    "floating",
    "master",
    "grid",
    "monocle",
    "dwindle",
    "scrolling",
    "workspaces",
    "window-policy",
    "decorations",
    "window-menu",
    "alerts",
    "animations",
    "binds",
    "window-rules",
    "overview",
];

/// When the host restarts a program plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restart {
    /// Whenever it exits.
    Always,
    /// When it exits with a failure. The default.
    OnFailure,
    /// Never.
    Never,
}

impl Restart {
    /// The spelling in the file.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Restart::Always => "always",
            Restart::OnFailure => "on-failure",
            Restart::Never => "never",
        }
    }
}

/// One entry of the block.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginEntry {
    /// The plugin's name.
    pub name: String,
    /// Where the entry is written (the first place, when later files changed it).
    pub span: Span,
    /// `path=`: the file to use instead of searching, as written.
    pub path: Option<String>,
    /// `watch=`: reload when the artifact or a source file changes.
    pub watch: Option<bool>,
    /// `isolate=`: run it in a child process.
    pub isolate: Option<bool>,
    /// `restart=`: when the host restarts a program plugin.
    pub restart: Option<Restart>,
    /// The `command` child: the exact argv of a program plugin.
    pub command: Option<Vec<String>>,
}

/// The merged `plugins` block.
#[derive(Clone, Debug, PartialEq)]
pub struct Plugins {
    /// Where the block is written (the first place).
    pub span: Span,
    /// `isolate=` on the block: run every native plugin in a child process.
    pub isolate: Option<bool>,
    /// The entries, in load order.
    pub entries: Vec<PluginEntry>,
}

/// Replaces each `stock` child by one leaf for every stock plugin, at its place. `stock remove=#true` removes them all.
pub(crate) fn expand_stock(children: Vec<Node>, diagnostics: &mut Vec<Diagnostic>) -> Vec<Node> {
    let mut expanded = Vec::with_capacity(children.len());
    for child in children {
        if child.name != "stock" {
            expanded.push(child);
            continue;
        }
        let others = child.props.iter().filter(|prop| prop.name != "remove").count();
        if !child.args.is_empty() || others > 0 || child.children.is_some() {
            diagnostics.push(Diagnostic::error(
                Some(child.span),
                "`stock` takes no arguments, properties or block; to drop one stock plugin, write it with `remove=#true`".to_owned(),
            ));
            continue;
        }
        for name in STOCK_PLUGINS {
            expanded.push(Node {
                name: (*name).to_owned(),
                ty: None,
                span: child.span,
                args: Vec::new(),
                props: child.props.clone(),
                children: None,
            });
        }
    }
    expanded
}

/// Reads the merged top-level nodes' `plugins` block, or `None` when there is none.
pub(crate) fn read(nodes: &[Node], diagnostics: &mut Vec<Diagnostic>) -> Option<Plugins> {
    let block = nodes.iter().find(|node| node.name == "plugins")?;
    if !block.args.is_empty() {
        diagnostics.push(Diagnostic::error(
            Some(block.span),
            "`plugins` takes no argument; its entries go in the block".to_owned(),
        ));
    }
    let Some(children) = &block.children else {
        diagnostics.push(Diagnostic::error(
            Some(block.span),
            "`plugins` is a block: write `plugins { stock }`".to_owned(),
        ));
        return None;
    };
    let mut isolate = None;
    for prop in &block.props {
        match (prop.name.as_str(), &prop.value) {
            ("isolate", Scalar::Bool(flag)) => isolate = Some(*flag),
            ("isolate", other) => diagnostics.push(Diagnostic::error(
                Some(prop.span),
                format!("`isolate` must be #true or #false, not {}", other.kind()),
            )),
            (name, _) => diagnostics.push(Diagnostic::error(
                Some(prop.span),
                format!("`plugins` has no property `{name}`; the only one is `isolate`"),
            )),
        }
    }
    let entries = children.iter().filter_map(|child| entry(child, diagnostics)).collect();
    Some(Plugins {
        span: block.span,
        isolate,
        entries,
    })
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-' || character == '_')
}

fn entry(node: &Node, diagnostics: &mut Vec<Diagnostic>) -> Option<PluginEntry> {
    let before = diagnostics.len();
    let fail = |diagnostics: &mut Vec<Diagnostic>, span: Span, message: String| {
        diagnostics.push(Diagnostic::error(Some(span), message));
    };
    if !valid_name(&node.name) {
        fail(
            diagnostics,
            node.span,
            format!("`{}` is not a plugin name: use letters, digits, `-` and `_`", node.name),
        );
    }
    if let Some(arg) = node.args.first() {
        fail(
            diagnostics,
            arg.span,
            format!(
                "the plugin `{}` takes no argument; set `path=` or add a `command` child",
                node.name
            ),
        );
    }
    let mut entry = PluginEntry {
        name: node.name.clone(),
        span: node.span,
        path: None,
        watch: None,
        isolate: None,
        restart: None,
        command: None,
    };
    for Prop { name, value, span, .. } in &node.props {
        match (name.as_str(), value) {
            ("path", Scalar::Str(path)) if !path.is_empty() => entry.path = Some(path.clone()),
            ("path", _) => fail(diagnostics, *span, "`path` must be a non-empty string".to_owned()),
            ("watch", Scalar::Bool(flag)) => entry.watch = Some(*flag),
            ("isolate", Scalar::Bool(flag)) => entry.isolate = Some(*flag),
            ("watch" | "isolate", other) => fail(
                diagnostics,
                *span,
                format!("`{name}` must be #true or #false, not {}", other.kind()),
            ),
            ("restart", Scalar::Str(text)) => match text.as_str() {
                "always" => entry.restart = Some(Restart::Always),
                "on-failure" => entry.restart = Some(Restart::OnFailure),
                "never" => entry.restart = Some(Restart::Never),
                _ => fail(
                    diagnostics,
                    *span,
                    format!("`restart` is \"always\", \"on-failure\" or \"never\", not \"{text}\""),
                ),
            },
            ("restart", _) => fail(
                diagnostics,
                *span,
                "`restart` must be \"always\", \"on-failure\" or \"never\"".to_owned(),
            ),
            _ => fail(
                diagnostics,
                *span,
                format!("a plugin entry has no property `{name}`; it has path, watch, isolate and restart"),
            ),
        }
    }
    for child in node.kids() {
        if child.name != "command" {
            fail(
                diagnostics,
                child.span,
                format!(
                    "a plugin entry has no child `{}`; its only child is `command`",
                    child.name
                ),
            );
            continue;
        }
        let mut argv = Vec::new();
        for arg in &child.args {
            match &arg.value {
                Scalar::Str(word) => argv.push(word.clone()),
                other => fail(
                    diagnostics,
                    arg.span,
                    format!("`command` is a list of strings, not {}", other.kind()),
                ),
            }
        }
        if argv.is_empty() {
            fail(
                diagnostics,
                child.span,
                "`command` needs the program and its arguments, as strings".to_owned(),
            );
        }
        if child.children.is_some() || !child.props.is_empty() {
            fail(
                diagnostics,
                child.span,
                "`command` is a list of strings and nothing else".to_owned(),
            );
        }
        entry.command = Some(argv);
    }
    if node.children.is_some() && entry.command.is_none() && diagnostics.len() == before {
        fail(
            diagnostics,
            node.span,
            format!(
                "the block of `{}` needs a `command` child; without one, write it with no block",
                node.name
            ),
        );
    }
    (diagnostics.len() == before).then_some(entry)
}
