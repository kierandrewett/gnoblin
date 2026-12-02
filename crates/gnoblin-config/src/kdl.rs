//! `config.kdl`: from the merged KDL tree to the document.
//!
//! `gnoblin-kdl` reads the files, expands the includes and merges by syntax. This module is the rest of the design's
//! "From KDL to a document": it lowers the merged tree to [`Value`], with a table that remembers the file, line and column
//! of every value, runs the document through [`Config::from_value`], and turns every problem it reports into a message that
//! names the place the setting was written.
//!
//! # Core sections and plugin sections
//!
//! Every top-level node is an `include` (gone by now), a core section, `plugins`, or a section that belongs to a plugin.
//!
//! * A core section is a key of [`TOP_LEVEL_KEYS`]. It is lowered with the schema's help and validated by
//!   [`Config::from_value`]; a misspelt key inside one is an error, as it always was.
//! * `plugins` is lowered from the block `gnoblin-kdl` read, as `{ isolate, entries }`, entries in load order.
//! * Any other node is a plugin section. It is kept, lowered without a schema, in the document's `plugin-sections` table, and
//!   a plugin reads the one with its own name. A section that no enabled plugin owns, and that is no core section, is a warning
//!   with a suggestion, so disabling a plugin does not break the file. With no `plugins` block the stock set is enabled.
//!
//! # Lowering
//!
//! | KDL                                           | `Value`                                               |
//! | --------------------------------------------- | ----------------------------------------------------- |
//! | Leaf with one argument: `ratio 0.6`           | The scalar                                            |
//! | Leaf with several arguments                   | A list                                                |
//! | Leaf with no argument and no property: `stock`| `true`                                                |
//! | Leaf with properties only: `position x=0 y=0` | A table of the properties                             |
//! | Leaf with arguments and properties            | A table: the properties, and `args` with the list     |
//! | Block: `master { … }`                         | A table of its children, and of its properties        |
//! | Keyed blocks of one name in a plugin section  | A list of tables, each with its key in `key`          |
//! | A property and a child of one name            | An error                                              |
//!
//! Where the schema declares a collection ([`SHAPES`]) the schema decides the value, because `value::Map` is sorted and
//! cannot keep the order a list needs:
//!
//! * a list of scalars is a list even with one argument (`exclude "mpv"`), and an empty node is the empty list;
//! * a list of tables is a [`Value::List`] of the items in the order they were written;
//! * a table of tables is a [`Value::Map`] by key.
//!
//! The items of a collection are written as the children of a block of its name (`workspaces { workspace "1" { … } }`), as
//! keyed blocks of its name (`output "DP-2" { … }`), or as keyed blocks of its singular name (`source "gb" { … }` in
//! `input-sources`). The key of an item is its first argument, or for a table its node name, and it fills the item's key
//! field (`id` of a workspace and of an input source, `name` of a gesture, `button` of a pad button).
//!
//! `args` and `key` are the two names this module makes up. A property or child of the same name beside the thing they stand
//! for is an error.
//!
//! # Spans
//!
//! The span table is keyed by [`Path`], not by dotted text, because a key may hold a dot (`org.gnome.Loupe`, `DP-1.1`).

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::path::Path as FilePath;

use gnoblin_kdl::{Diagnostic, Loaded, Node, Options, Plugins, STOCK_PLUGINS, Scalar, Severity, Span};

use crate::document::{Config, Salvaged, TOP_LEVEL_KEYS, salvage};
use crate::generated::SHAPES;
use crate::model::{Shape, ShapeKind};
use crate::path::Path;
use crate::problem::{Fault, Problem, Report};
use crate::value::Value;

/// The name of the configuration file.
pub const FILE_NAME: &str = "config.kdl";

/// The place every value of the document was written, and every name.
///
/// A value has two places: where its node starts (the name) and where the value itself is written. A problem with the value
/// ("expected a scale from 0.5 to 4") points at the value; a problem with the name (an unknown key) points at the name.
#[derive(Clone, Debug, Default)]
pub struct SpanTable {
    names: HashMap<Path, Span>,
    values: HashMap<Path, Span>,
}

impl SpanTable {
    fn name(&mut self, path: Path, span: Span) {
        self.names.insert(path, span);
    }

    fn value(&mut self, path: Path, span: Span) {
        self.values.insert(path, span);
    }

    /// The place the value of `path` was written, or where its node starts when there is no separate value.
    #[must_use]
    pub fn get(&self, path: &Path) -> Option<Span> {
        self.values.get(path).or_else(|| self.names.get(path)).copied()
    }

    /// The place the name of `path` was written, or its value when there is no node.
    #[must_use]
    pub fn get_name(&self, path: &Path) -> Option<Span> {
        self.names.get(path).or_else(|| self.values.get(path)).copied()
    }

    /// The place of `path`, or of the nearest thing above it that has one.
    #[must_use]
    pub fn nearest(&self, path: &Path) -> Option<Span> {
        self.nearest_by(path, Self::get)
    }

    /// [`SpanTable::nearest`], looking at names first.
    #[must_use]
    pub fn nearest_name(&self, path: &Path) -> Option<Span> {
        self.nearest_by(path, Self::get_name)
    }

    fn nearest_by(&self, path: &Path, find: fn(&Self, &Path) -> Option<Span>) -> Option<Span> {
        let mut current = Some(path.clone());
        while let Some(path) = current {
            if let Some(span) = find(self, &path) {
                return Some(span);
            }
            current = path.parent();
        }
        None
    }
}

/// The result of lowering: the document and where it came from.
#[derive(Debug)]
pub struct Lowered {
    /// The document: core sections, `plugins` and `plugin-sections`.
    pub value: Value,
    /// Where each value was written.
    pub spans: SpanTable,
    /// What lowering found.
    pub diagnostics: Vec<Diagnostic>,
}

fn shape_at(schema: &[String]) -> Option<&'static Shape> {
    let joined = schema.join(".");
    SHAPES.iter().find(|shape| shape.path == joined)
}

struct Lowerer {
    spans: SpanTable,
    diagnostics: Vec<Diagnostic>,
    /// Plugin sections have no schema in the core: no shape applies in them.
    plugin_mode: bool,
}

fn is_keyed(node: &Node) -> bool {
    node.children.is_some() && !node.args.is_empty()
}

impl Lowerer {
    fn error(&mut self, span: Span, message: String) {
        self.diagnostics.push(Diagnostic::error(Some(span), message));
    }

    fn scalar(&mut self, value: &Scalar, span: Span, path: &Path) -> Option<Value> {
        self.spans.value(path.clone(), span);
        match value {
            Scalar::Null => {
                self.error(
                    span,
                    "`#null` is not a value a setting can have; leave the setting out".to_owned(),
                );
                None
            }
            Scalar::Bool(flag) => Some(Value::Bool(*flag)),
            Scalar::Int(number) => match i64::try_from(*number) {
                Ok(number) => Some(Value::Integer(number)),
                Err(_) => {
                    self.error(
                        span,
                        format!("{number} is outside the range of whole numbers a setting holds"),
                    );
                    None
                }
            },
            Scalar::Float(number) => Some(Value::Float(*number)),
            Scalar::Str(text) => Some(Value::String(text.clone())),
        }
    }

    fn arguments(&mut self, node: &Node, skip: usize, path: &Path) -> Vec<Value> {
        let mut values = Vec::new();
        for arg in node.args.iter().skip(skip) {
            let at = path.entry(values.len());
            if let Some(value) = self.scalar(&arg.value, arg.span, &at) {
                values.push(value);
            }
        }
        values
    }

    /// A node with no block.
    fn leaf(&mut self, node: &Node, path: &Path) -> Option<Value> {
        if node.props.is_empty() {
            return match node.args.len() {
                0 => Some(Value::Bool(true)),
                1 => self.scalar(&node.args[0].value, node.args[0].span, path),
                _ => Some(Value::List(self.arguments(node, 0, path))),
            };
        }
        self.block_map(node, &[], path, 0).map(Value::Map)
    }

    /// A node as a table: its properties, the arguments after `skip` as `args`, and its children.
    fn block_map(
        &mut self,
        node: &Node,
        schema: &[String],
        path: &Path,
        skip: usize,
    ) -> Option<BTreeMap<String, Value>> {
        let mut map = BTreeMap::new();
        if node.args.len() > skip {
            let args = Value::List(self.arguments(node, skip, &path.key("args")));
            map.insert("args".to_owned(), args);
        }
        for prop in &node.props {
            let at = path.key(&prop.name);
            if map.contains_key(&prop.name) {
                self.error(
                    prop.span,
                    format!(
                        "`{}` is the name of the arguments here; use another name for the property",
                        prop.name
                    ),
                );
                continue;
            }
            if let Some(value) = self.scalar(&prop.value, prop.span, &at) {
                map.insert(prop.name.clone(), value);
            }
        }
        if let Some(children) = &node.children {
            let refs: Vec<&Node> = children.iter().collect();
            self.children(&refs, schema, path, &mut map);
        }
        Some(map)
    }

    /// The name a child is stored under: a singular name is the collection it feeds (`source` in `input-sources`).
    fn field_of(&self, schema: &[String], name: &str) -> String {
        if self.plugin_mode {
            return name.to_owned();
        }
        let mut here = schema.to_vec();
        here.push(name.to_owned());
        if shape_at(&here).is_some() {
            return name.to_owned();
        }
        here.pop();
        here.push(format!("{name}s"));
        match shape_at(&here) {
            Some(shape) if shape.kind != ShapeKind::Scalars => format!("{name}s"),
            _ => name.to_owned(),
        }
    }

    fn children(&mut self, children: &[&Node], schema: &[String], path: &Path, map: &mut BTreeMap<String, Value>) {
        let mut order: Vec<String> = Vec::new();
        let mut groups: HashMap<String, Vec<&Node>> = HashMap::new();
        for child in children {
            let field = self.field_of(schema, &child.name);
            if !groups.contains_key(&field) {
                order.push(field.clone());
            }
            groups.entry(field).or_default().push(child);
        }
        for field in order {
            let nodes = &groups[&field];
            let mut here = schema.to_vec();
            here.push(field.clone());
            let at = path.key(&field);
            let value = match (self.plugin_mode, shape_at(&here)) {
                (false, Some(shape)) => self.collection(shape, &field, nodes, &here, &at),
                _ => self.group(nodes, &here, &at),
            };
            let Some(value) = value else {
                continue;
            };
            match map.entry(field) {
                Entry::Occupied(slot) => {
                    let field = slot.key();
                    self.error(
                        nodes[0].span,
                        format!("`{field}` is written both as a property and as a child"),
                    );
                }
                Entry::Vacant(slot) => {
                    slot.insert(value);
                }
            }
        }
    }

    /// The nodes of one name, with no shape to say what they are.
    fn group(&mut self, nodes: &[&Node], schema: &[String], path: &Path) -> Option<Value> {
        if nodes.iter().all(|node| is_keyed(node)) {
            let mut list = Vec::new();
            for (index, node) in nodes.iter().enumerate() {
                let at = path.entry(index);
                self.spans.name(at.clone(), node.span);
                let mut map = self.block_map(node, schema, &at, 1)?;
                if map.contains_key("key") {
                    self.error(
                        node.span,
                        "`key` is the name of the key here; use another name".to_owned(),
                    );
                    continue;
                }
                map.insert("key".to_owned(), Value::String(node.args[0].value.key_text()));
                list.push(Value::Map(map));
            }
            return Some(Value::List(list));
        }
        if let [node] = nodes {
            return self.node(node, schema, path);
        }
        let second = nodes[1];
        self.error(
            second.span,
            format!(
                "`{}` is written with a key and without one; give every `{}` a key, or none",
                second.name, second.name
            ),
        );
        None
    }

    fn node(&mut self, node: &Node, schema: &[String], path: &Path) -> Option<Value> {
        self.spans.name(path.clone(), node.span);
        if node.children.is_some() {
            self.block_map(node, schema, path, 0).map(Value::Map)
        } else {
            self.leaf(node, path)
        }
    }

    fn collection(
        &mut self,
        shape: &Shape,
        field: &str,
        nodes: &[&Node],
        schema: &[String],
        path: &Path,
    ) -> Option<Value> {
        match shape.kind {
            ShapeKind::Scalars => {
                let node = nodes[0];
                self.spans.name(path.clone(), node.span);
                if node.children.is_some() || !node.props.is_empty() {
                    self.error(
                        node.span,
                        format!("`{field}` is a list: write its values as arguments, as in `{field} \"a\" \"b\"`"),
                    );
                    return None;
                }
                Some(Value::List(self.arguments(node, 0, path)))
            }
            ShapeKind::RecordList | ShapeKind::RecordMap => self.records(shape, field, nodes, schema, path),
        }
    }

    fn records(
        &mut self,
        shape: &Shape,
        field: &str,
        nodes: &[&Node],
        schema: &[String],
        path: &Path,
    ) -> Option<Value> {
        let map_shape = shape.kind == ShapeKind::RecordMap;
        let mut items: Vec<(Option<String>, &Node, usize)> = Vec::new();
        for node in nodes {
            self.spans.name(path.clone(), node.span);
            let block_form = node.name == field && node.args.is_empty();
            if block_form {
                if let Some(prop) = node.props.first() {
                    self.error(
                        prop.span,
                        format!(
                            "`{field}` is a block of its entries and has no property `{}`",
                            prop.name
                        ),
                    );
                    continue;
                }
                for child in node.children.iter().flatten() {
                    let key = child.args.first().map(|arg| arg.value.key_text());
                    let skip = usize::from(key.is_some());
                    let key = key.or_else(|| map_shape.then(|| child.name.clone()));
                    items.push((key, child, skip));
                }
                continue;
            }
            let key = node.args.first().map(|arg| arg.value.key_text());
            if key.is_none() && map_shape {
                self.error(
                    node.span,
                    format!(
                        "an entry of `{field}` needs a key: write `{} \"KEY\" {{ … }}`",
                        node.name
                    ),
                );
                continue;
            }
            items.push((key.clone(), node, usize::from(key.is_some())));
        }
        let mut item_schema = schema.to_vec();
        item_schema.push("*".to_owned());
        if map_shape {
            let mut table = BTreeMap::new();
            for (key, node, skip) in items {
                let key = key.unwrap_or_default();
                let at = path.key(&key);
                self.spans.name(at.clone(), node.span);
                if table.contains_key(&key) {
                    self.error(node.span, format!("`{key}` is written twice in `{field}`"));
                    continue;
                }
                if let Some(item) = self.block_map(node, &item_schema, &at, skip) {
                    table.insert(key, Value::Map(item));
                }
            }
            return Some(Value::Map(table));
        }
        let mut list = Vec::new();
        for (key, node, skip) in items {
            let at = path.entry(list.len());
            self.spans.name(at.clone(), node.span);
            let Some(mut item) = self.block_map(node, &item_schema, &at, skip) else {
                continue;
            };
            if let (Some(key), Some(key_field)) = (key, shape.key_field) {
                if item.contains_key(key_field) {
                    self.error(
                        node.span,
                        format!("the key \"{key}\" and `{key_field}` both name this entry's {key_field}; write one"),
                    );
                    continue;
                }
                self.spans
                    .value(at.key(key_field), node.args.first().map_or(node.span, |arg| arg.span));
                item.insert(key_field.to_owned(), Value::String(key));
            }
            list.push(Value::Map(item));
        }
        Some(Value::List(list))
    }
}

fn plugins_value(plugins: &Plugins, spans: &mut SpanTable) -> Value {
    let root = Path::root().key("plugins");
    spans.name(root.clone(), plugins.span);
    let mut block = BTreeMap::new();
    if let Some(isolate) = plugins.isolate {
        block.insert("isolate".to_owned(), Value::Bool(isolate));
    }
    let mut entries = Vec::new();
    for (index, entry) in plugins.entries.iter().enumerate() {
        let at = root.key("entries").entry(index);
        spans.name(at.clone(), entry.span);
        let mut item = BTreeMap::new();
        item.insert("name".to_owned(), Value::string(entry.name.clone()));
        if let Some(path) = &entry.path {
            item.insert("path".to_owned(), Value::string(path.clone()));
        }
        if let Some(watch) = entry.watch {
            item.insert("watch".to_owned(), Value::Bool(watch));
        }
        if let Some(isolate) = entry.isolate {
            item.insert("isolate".to_owned(), Value::Bool(isolate));
        }
        if let Some(restart) = entry.restart {
            item.insert("restart".to_owned(), Value::string(restart.as_str()));
        }
        if let Some(command) = &entry.command {
            item.insert(
                "command".to_owned(),
                Value::List(command.iter().cloned().map(Value::String).collect()),
            );
        }
        entries.push(Value::Map(item));
    }
    block.insert("entries".to_owned(), Value::List(entries));
    Value::Map(block)
}

/// The closest of `candidates` to `name`, when it is near enough to be a typing mistake.
fn suggest<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    candidates
        .map(|candidate| (distance(name, candidate), candidate))
        .filter(|(distance, candidate)| *distance <= 2 && *distance * 2 <= candidate.chars().count().max(2))
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, candidate)| candidate)
}

fn distance(left: &str, right: &str) -> usize {
    let right: Vec<char> = right.chars().collect();
    let mut row: Vec<usize> = (0..=right.len()).collect();
    for (index, character) in left.chars().enumerate() {
        let mut previous = row[0];
        row[0] = index + 1;
        for (column, other) in right.iter().enumerate() {
            let above = row[column + 1];
            let cost = usize::from(character != *other);
            row[column + 1] = (previous + cost).min(above + 1).min(row[column] + 1);
            previous = above;
        }
    }
    row[right.len()]
}

/// Lowers the merged tree of `loaded`.
#[must_use]
pub fn lower(loaded: &Loaded) -> Lowered {
    let mut core: Vec<&Node> = Vec::new();
    let mut foreign: Vec<&Node> = Vec::new();
    let mut lowerer = Lowerer {
        spans: SpanTable::default(),
        diagnostics: Vec::new(),
        plugin_mode: false,
    };
    for node in &loaded.nodes {
        match node.name.as_str() {
            "plugins" => {}
            "plugin-sections" => lowerer.error(
                node.span,
                "`plugin-sections` is the name the document keeps plugin sections under; use another name".to_owned(),
            ),
            name if TOP_LEVEL_KEYS.contains(&name) => core.push(node),
            _ => foreign.push(node),
        }
    }
    let mut document = BTreeMap::new();
    lowerer.children(&core, &[], &Path::root(), &mut document);
    if let Some(plugins) = &loaded.plugins {
        document.insert("plugins".to_owned(), plugins_value(plugins, &mut lowerer.spans));
    }

    // Plugin sections: kept whole, and warned about when nothing owns them.
    let enabled: Vec<&str> = match &loaded.plugins {
        Some(plugins) => plugins.entries.iter().map(|entry| entry.name.as_str()).collect(),
        None => STOCK_PLUGINS.to_vec(),
    };
    if let Some(plugins) = &loaded.plugins {
        for entry in &plugins.entries {
            if TOP_LEVEL_KEYS.contains(&entry.name.as_str()) && !STOCK_PLUGINS.contains(&entry.name.as_str()) {
                lowerer.error(
                    entry.span,
                    format!(
                        "the plugin `{}` has the name of a core section, and a plugin may not take one",
                        entry.name
                    ),
                );
            }
        }
    }
    lowerer.plugin_mode = true;
    let mut sections = BTreeMap::new();
    lowerer.children(&foreign, &[], &Path::root().key("plugin-sections"), &mut sections);
    let mut seen: Vec<&str> = Vec::new();
    for node in &foreign {
        if seen.contains(&node.name.as_str()) || enabled.contains(&node.name.as_str()) {
            continue;
        }
        seen.push(&node.name);
        let removal = loaded
            .removed
            .iter()
            .find(|removal| removal.name == node.name && removal.parents == ["plugins"]);
        let message = if let Some(removal) = removal {
            format!(
                "`{}` names no enabled plugin (removed at {}), so the section is unused",
                node.name,
                loaded.sources.locate(removal.span)
            )
        } else if let Some(near) = suggest(
            &node.name,
            TOP_LEVEL_KEYS.iter().copied().chain(enabled.iter().copied()),
        ) {
            format!("`{}` belongs to no plugin; did you mean `{near}`?", node.name)
        } else {
            format!(
                "`{}` is no core section and names no enabled plugin, so the section is unused",
                node.name
            )
        };
        lowerer.diagnostics.push(Diagnostic::warning(Some(node.span), message));
    }
    if !sections.is_empty() {
        document.insert("plugin-sections".to_owned(), Value::Map(sections));
    }
    Lowered {
        value: Value::Map(document),
        spans: lowerer.spans,
        diagnostics: lowerer.diagnostics,
    }
}

/// A `config.kdl` read, lowered and validated.
#[derive(Debug)]
pub struct Document {
    /// The files, the merged tree and the plugins block.
    pub loaded: Loaded,
    /// The lowered document. Empty when a file could not be read.
    pub value: Value,
    /// Where each value was written.
    pub spans: SpanTable,
    /// Every problem found before validation: reading, merging, lowering and the `plugins` block, errors and warnings, in
    /// the order they were found.
    pub diagnostics: Vec<Diagnostic>,
    /// The validated document, or `None` when [`Document::diagnostics`] holds an error and validation was not attempted.
    pub config: Option<Result<Config, Report>>,
}

/// Reads the file at `path` and everything it includes, and validates the result.
#[must_use]
pub fn read(path: &FilePath, options: &Options) -> Document {
    let mut loaded = gnoblin_kdl::load(path, options);
    let mut diagnostics = std::mem::take(&mut loaded.diagnostics);
    if loaded.has_errors() {
        return Document {
            loaded,
            value: Value::Map(BTreeMap::new()),
            spans: SpanTable::default(),
            diagnostics,
            config: None,
        };
    }
    let lowered = lower(&loaded);
    diagnostics.extend(lowered.diagnostics);
    let failed = diagnostics.iter().any(|found| found.severity == Severity::Error);
    let config = (!failed).then(|| Config::from_value(lowered.value.clone()));
    Document {
        loaded,
        value: lowered.value,
        spans: lowered.spans,
        diagnostics,
        config,
    }
}

impl Document {
    /// Whether the document cannot be used as it stands: a problem before validation, or a section that does not validate.
    #[must_use]
    pub fn has_errors(&self) -> bool {
        !matches!(self.config, Some(Ok(_)))
    }

    /// The validated document, when there is one.
    #[must_use]
    pub fn accepted(&self) -> Option<&Config> {
        match &self.config {
            Some(Ok(config)) => Some(config),
            _ => None,
        }
    }

    /// A problem of validation with the place its setting was written in front of it.
    #[must_use]
    pub fn describe(&self, problem: &Problem) -> String {
        let found = match problem.fault {
            Fault::UnknownKey { .. } | Fault::Removed { .. } => self.spans.nearest_name(&problem.path),
            _ => self.spans.nearest(&problem.path),
        };
        match found {
            Some(span) => format!("{}: {problem}", self.loaded.sources.locate(span)),
            None => problem.to_string(),
        }
    }

    /// Every message, errors and warnings, each as `severity: file:line:column: text`.
    ///
    /// The deprecated spellings the document used are warnings here, each with the place it was written.
    #[must_use]
    pub fn messages(&self) -> Vec<String> {
        let mut messages: Vec<String> = self
            .diagnostics
            .iter()
            .map(|found| found.render_with_severity(&self.loaded.sources))
            .collect();
        match &self.config {
            Some(Ok(config)) => {
                for deprecation in config.deprecations() {
                    let place = self
                        .spans
                        .nearest(&deprecation.path)
                        .map_or_else(String::new, |span| format!("{}: ", self.loaded.sources.locate(span)));
                    messages.push(format!("warning: {place}{deprecation}"));
                }
            }
            Some(Err(report)) => {
                messages.extend(
                    report
                        .problems()
                        .iter()
                        .map(|problem| format!("error: {}", self.describe(problem))),
                );
            }
            None => {}
        }
        messages
    }

    /// The document with the sections that hold a problem dropped, as a login keeps what it can. `None` when the files could
    /// not be read or lowered.
    #[must_use]
    pub fn salvage(&self) -> Option<Salvaged> {
        let failed = self.diagnostics.iter().any(|found| found.severity == Severity::Error);
        (!failed).then(|| salvage(self.value.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_one_typing_mistake_away_is_suggested_and_a_far_one_is_not() {
        let names = ["dwindle", "master", "scrolling"];
        assert_eq!(suggest("dwindel", names.iter().copied()), Some("dwindle"));
        assert_eq!(suggest("mastr", names.iter().copied()), Some("master"));
        assert_eq!(suggest("focus-dim", names.iter().copied()), None);
    }

    #[test]
    fn an_edit_distance_counts_insertions_deletions_and_substitutions() {
        assert_eq!(distance("kitten", "sitting"), 3);
        assert_eq!(distance("", "abc"), 3);
        assert_eq!(distance("same", "same"), 0);
    }
}
