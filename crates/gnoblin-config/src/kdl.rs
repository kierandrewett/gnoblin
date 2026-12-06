//! `config.kdl`: from the merged KDL tree to the document.
//!
//! `gnoblin-kdl` reads the files, expands the includes and merges them, with the schema's collections and core sections that
//! [`read`] gives it. This module is the rest of the design's "From KDL to a document": it lowers the merged tree to
//! [`Value`], with a table that remembers the file, line and column of every value, runs the document through
//! [`Config::from_value`], and turns every problem it reports into a message that names the place the setting was written.
//! [`read`] is the only way in, so no tree is lowered without that merge.
//!
//! # Core sections and plugin sections
//!
//! Every top-level node is an `include` (gone by now), a core section, or a section that belongs to a plugin.
//!
//! * A core section is a key of [`TOP_LEVEL_KEYS`]. It is lowered with the schema's help and validated by
//!   [`Config::from_value`]; a misspelt key inside one is an error, as it always was. A key the core no longer has
//!   ([`REMOVED_CORE_KEYS`]) is a warning that says what to write instead, and the line is dropped, so a file that still
//!   writes it loads.
//! * Any other node is a plugin section, named after its plugin: a block, or a leaf with one boolean (`overview false` is
//!   `overview { enabled false }`; a core section has no such shorthand). `gnoblin-kdl` reads and checks the two keys that
//!   are the host's (`enabled`, `path`); every other key is the plugin's, except `watch`, a removed key that is a warning and
//!   is dropped (every enabled plugin's file is watched). The section is kept,
//!   lowered without a schema, in the document's `plugin-sections` table, and a plugin reads the one with its own name. A
//!   name that is close to a core section (or to a bundled plugin) but is neither is a warning with a suggestion, as that is
//!   a typing mistake; any other name may be an installed plugin and is accepted.
//!
//! # Booleans
//!
//! A bare `true` or `false` is a boolean, the same value as `#true` and `#false`; a quoted `"true"` is a string and is never
//! cast. Where the schema declares a boolean (the generated [`FLAGS`] table) the value is checked: `true` and `#true` are
//! accepted, and any other value, a quoted `"true"` included, is an error that says `expected true or false`. A setting that
//! also takes `"inherit"` keeps that word. A boolean setting written with no value is an error too. Everywhere else a boolean
//! stays a boolean, whichever way it was written: a string setting given `true` or `#true` is refused as not a string, and a
//! setting a plugin owns (a plugin section's keys other than `enabled`) is a boolean for the typed `Config` of the plugin host
//! (phase 2), which checks it against the type the plugin declares. Write `"true"` in quotes for the string.
//!
//! # Lowering
//!
//! | KDL                                           | `Value`                                               |
//! | --------------------------------------------- | ----------------------------------------------------- |
//! | Leaf with one argument: `ratio 0.6`           | The scalar                                            |
//! | Leaf with several arguments                   | A list                                                |
//! | Leaf with no argument and no property         | `true`, except for a boolean setting, which needs its value |
//! | Leaf with properties only: `position x=0 y=0` | A table of the properties                             |
//! | Leaf with arguments and properties            | A table: the properties, and `args` with the list     |
//! | Block: `master { … }`                         | A table of its children (a block has no properties)   |
//! | Keyed blocks of one name in a plugin section  | A list of tables, each with its key in `key`          |
//! | Several `NAME key=value` of one name there    | Keyed entries too, alone or beside keyed blocks       |
//! | Several leaves of one name there              | A list in the order written; a keyed entry among them is its table with `key` |
//! | A property and a child of one name            | An error                                              |
//!
//! Where the schema declares a collection ([`SHAPES`]) the schema decides the value, because `value::Map` is sorted and
//! cannot keep the order a list needs:
//!
//! * a list of scalars is a list even with one argument (`exclude "mpv"`), and an empty node is the empty list;
//! * a list of tables is a [`Value::List`] of the items in the order they were written;
//! * a table of tables is a [`Value::Map`] by key.
//!
//! The items of a collection are written as the children of a block of its name (`input-sources { source "us" { … } }`), as
//! keyed blocks of its name (`output "DP-2" { … }`), or as keyed blocks of its singular name (`source "gb" { … }` in
//! `input-sources`). The key of an item is its first argument, a string or a whole number, or for a table its node name, and
//! it fills the item's key field (`id` of an input source, `name` of a gesture, `button` of a pad button).
//!
//! The forms are one: [`read`] gives the merge in `gnoblin-kdl` the schema's collections, so the merge, which applies every
//! node in the order it is written (an include's nodes where the include line is), merges an item with the item of the same
//! key whichever form either is written in, and a later setting replaces an earlier one at any depth. By the time a tree is
//! lowered each collection is one block of its name with one node per key. An item with a key written twice in one stretch of
//! a file (with no `include` line between the two) is an error. Every value keeps the place of the node that wrote it last.
//!
//! `args` and `key` are the two names this module makes up. A property or child of the same name beside the thing they stand
//! for is an error.
//!
//! # Spans
//!
//! The span table is keyed by [`Path`], not by dotted text, because a key may hold a dot (`org.gnome.Loupe`, `DP-1.1`).

use std::borrow::Cow;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::path::Path as FilePath;

use gnoblin_kdl::{
    BUNDLED, Collection, Diagnostic, Loaded, Node, Options, PluginSection, REMOVED_KEYS, RESERVED_KEYS, Scalar,
    Severity, Span,
};

use crate::document::{Config, Salvaged, TOP_LEVEL_KEYS, salvage};
use crate::generated::{FLAGS, SHAPES};
use crate::last_good::Store;
use crate::locate::{Environment, locate};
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
struct Lowered {
    /// The document: core sections and `plugin-sections`.
    pub value: Value,
    /// Where each value was written.
    pub spans: SpanTable,
    /// The plugin sections, in the order they were first written.
    pub plugins: Vec<PluginSection>,
    /// What lowering found.
    pub diagnostics: Vec<Diagnostic>,
}

fn shape_at(schema: &[String]) -> Option<&'static Shape> {
    let joined = schema.join(".");
    SHAPES.iter().find(|shape| shape.path == joined)
}

/// The name a child `name` of the core block at `schema` is stored under: a singular name is the collection it feeds (`source`
/// in `input-sources`).
fn field_name(schema: &[String], name: &str) -> String {
    let mut here = schema.to_vec();
    here.push(name.to_owned());
    if shape_at(&here).is_some() {
        return name.to_owned();
    }
    here.pop();
    // `stylus` feeds `styluses`, `source` feeds `sources`.
    let plural = if name.ends_with('s') {
        format!("{name}es")
    } else {
        format!("{name}s")
    };
    here.push(plural.clone());
    match shape_at(&here) {
        Some(shape) if shape.kind != ShapeKind::Scalars => plural,
        _ => name.to_owned(),
    }
}

/// The collections of the schema, for the merge: the record collection a node `name` in the block at `schema` writes, in a
/// core section. A plugin section has none.
fn collection_of(schema: &[String], name: &str) -> Option<Collection> {
    let section = schema.first().map_or(name, String::as_str);
    if !TOP_LEVEL_KEYS.contains(&section) {
        return None;
    }
    let field = field_name(schema, name);
    let mut here = schema.to_vec();
    here.push(field.clone());
    let shape = shape_at(&here)?;
    // The singular is the name `field_name` takes back to the field: `shortcut` for `shortcuts`, `stylus` for `styluses`.
    let singular = [field.strip_suffix("es"), field.strip_suffix('s')]
        .into_iter()
        .flatten()
        .find(|singular| field_name(schema, singular) == field)
        .unwrap_or(&field)
        .to_owned();
    (shape.kind != ShapeKind::Scalars).then(|| Collection {
        field,
        singular,
        keyed_by_name: shape.kind == ShapeKind::RecordMap,
        inherit: shape.inherit,
    })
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

/// An entry of a family of several in a plugin section: a key argument with a block, or a string key with properties
/// (`gesture "four-up" { … }` beside `gesture "mute" gesture="pinch" fingers=3`), the property form of a keyed block.
fn is_keyed_entry(node: &Node) -> bool {
    node.args
        .first()
        .is_some_and(|key| node.children.is_some() || (!node.props.is_empty() && matches!(key.value, Scalar::Str(_))))
}

/// What a value has to be at its place in the schema.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Want {
    /// Whatever it is written as.
    Any,
    /// A boolean: `true` or `false`.
    Flag,
    /// A boolean, or the word `"inherit"`.
    FlagOrInherit,
}

/// Whether `path` is the path `pattern` names, where a `*` in the pattern stands for any one name.
fn path_matches(pattern: &str, path: &str) -> bool {
    let mut names = path.split('.');
    pattern
        .split('.')
        .all(|part| names.next().is_some_and(|name| part == "*" || part == name))
        && names.next().is_none()
}

fn want_of_path(path: &str) -> Want {
    match FLAGS.iter().find(|(pattern, _)| path_matches(pattern, path)) {
        Some((_, true)) => Want::FlagOrInherit,
        Some((_, false)) => Want::Flag,
        None => Want::Any,
    }
}

/// What the node at `schema` has to be.
fn want_at(schema: &[String]) -> Want {
    want_of_path(&schema.join("."))
}

/// What the property `name` of the node at `schema` has to be.
fn want_flag(schema: &[String], name: &str) -> Want {
    let mut path = schema.join(".");
    if !path.is_empty() {
        path.push('.');
    }
    path.push_str(name);
    want_of_path(&path)
}

impl Lowerer {
    fn error(&mut self, span: Span, message: String) {
        self.diagnostics.push(Diagnostic::error(Some(span), message));
    }

    fn scalar(&mut self, value: &Scalar, span: Span, path: &Path, want: Want) -> Option<Value> {
        self.spans.value(path.clone(), span);
        if want != Want::Any {
            return self.flag(value, span, want, path);
        }
        match value {
            Scalar::Null => {
                self.error(
                    span,
                    "`#null` is not a value a setting can have; leave the setting out".to_owned(),
                );
                None
            }
            // A bare `true` or `false` is a boolean here, as `#true` is: where a boolean is expected the schema casts it (see
            // `flag`), where a string is expected validation refuses it as it refuses `#true`, and in a plugin section it is
            // the boolean the plugin's typed `Config` reads (phase 2).
            Scalar::Bool(flag) | Scalar::Bare(flag) => Some(Value::Bool(*flag)),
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

    /// A value where the schema wants a boolean: `true`, `false` or (for some settings) `"inherit"`. A refusal names the
    /// setting, as the validation of every other value does.
    fn flag(&mut self, value: &Scalar, span: Span, want: Want, path: &Path) -> Option<Value> {
        match value.flag() {
            Ok(flag) => Some(Value::Bool(flag)),
            Err(_) if want == Want::FlagOrInherit && value.as_str() == Some("inherit") => {
                Some(Value::String("inherit".to_owned()))
            }
            Err(message) => {
                let message = if want == Want::FlagOrInherit {
                    message.replacen("expected true or false", "expected true, false or \"inherit\"", 1)
                } else {
                    message
                };
                self.error(span, format!("{path}: {message}"));
                None
            }
        }
    }

    fn arguments(&mut self, node: &Node, skip: usize, path: &Path) -> Vec<Value> {
        let mut values = Vec::new();
        for arg in node.args.iter().skip(skip) {
            let at = path.entry(values.len());
            if let Some(value) = self.scalar(&arg.value, arg.span, &at, Want::Any) {
                values.push(value);
            }
        }
        values
    }

    /// A node with no block.
    fn leaf(&mut self, node: &Node, schema: &[String], path: &Path) -> Option<Value> {
        if node.props.is_empty() {
            let want = want_at(schema);
            return match node.args.len() {
                0 if want != Want::Any => {
                    self.error(
                        node.span,
                        format!(
                            "`{}` needs a value: write `{} true` or `{} false`",
                            node.name, node.name, node.name
                        ),
                    );
                    None
                }
                0 => Some(Value::Bool(true)),
                1 => self.scalar(&node.args[0].value, node.args[0].span, path, want),
                _ => Some(Value::List(self.arguments(node, 0, path))),
            };
        }
        self.block_map(node, schema, path, 0).map(Value::Map)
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
            let want = want_flag(schema, &prop.name);
            if let Some(value) = self.scalar(&prop.value, prop.span, &at, want) {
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
        field_name(schema, name)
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
        let keyed = if self.plugin_mode && nodes.len() > 1 {
            nodes.iter().all(|node| is_keyed_entry(node))
        } else {
            nodes.iter().all(|node| is_keyed(node))
        };
        if keyed {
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
        // In a plugin section the leaves of one name that one stretch of a file wrote are all kept (`gnoblin_kdl`'s merge,
        // "Plugin sections"), alone or beside keyed entries: a list in the order written, which the plugin reads.
        if self.plugin_mode && !nodes.iter().any(|node| node.children.is_some() && node.args.is_empty()) {
            let mut list = Vec::new();
            for (index, node) in nodes.iter().enumerate() {
                let at = path.entry(index);
                if !is_keyed_entry(node) {
                    list.extend(self.node(node, schema, &at));
                    continue;
                }
                self.spans.name(at.clone(), node.span);
                let Some(mut map) = self.block_map(node, schema, &at, 1) else {
                    continue;
                };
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
            self.leaf(node, schema, path)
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
        // `xkb-options "inherit"`, `area "inherit"`, `pad-buttons "inherit"`: the word, not a list of it.
        if let (true, [node]) = (shape.inherit, nodes)
            && node.children.is_none()
            && node.props.is_empty()
            && let [arg] = node.args.as_slice()
            && arg.value.as_str() == Some("inherit")
        {
            self.spans.name(path.clone(), node.span);
            self.spans.value(path.clone(), arg.span);
            return Some(Value::String("inherit".to_owned()));
        }
        match shape.kind {
            ShapeKind::Scalars => {
                let node = nodes[0];
                self.spans.name(path.clone(), node.span);
                for other in &nodes[1..] {
                    self.error(
                        other.span,
                        format!(
                            "`{field}` is written more than once; write all its values as arguments of one `{field}`"
                        ),
                    );
                }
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

    /// The entries of a record collection. The merge has applied every file in the order written and put each entry, whichever
    /// form wrote it, in the block of the collection's name, one node per key; the only other node here is an entry of a table
    /// with no key, which is refused.
    fn records(
        &mut self,
        shape: &Shape,
        field: &str,
        nodes: &[&Node],
        schema: &[String],
        path: &Path,
    ) -> Option<Value> {
        let map_shape = shape.kind == ShapeKind::RecordMap;
        let mut item_schema = schema.to_vec();
        item_schema.push("*".to_owned());
        let mut table = BTreeMap::new();
        let mut list: Vec<Value> = Vec::new();
        for node in nodes {
            self.spans.name(path.clone(), node.span);
            let entries: Vec<(&Node, Option<String>)> = if node.name == field && node.args.is_empty() {
                node.kids()
                    .iter()
                    .map(|entry| {
                        let key = entry.args.first().map(|arg| arg.value.key_text());
                        (entry, key.or_else(|| map_shape.then(|| entry.name.clone())))
                    })
                    .collect()
            } else {
                vec![(*node, node.args.first().map(|arg| arg.value.key_text()))]
            };
            for (entry, key) in entries {
                let skip = usize::from(!entry.args.is_empty());
                if map_shape {
                    let Some(key) = key else {
                        self.error(
                            entry.span,
                            format!(
                                "an entry of `{field}` needs a key: write `{} \"KEY\" {{ … }}`",
                                entry.name
                            ),
                        );
                        continue;
                    };
                    let at = path.key(&key);
                    self.spans.name(at.clone(), entry.span);
                    if let Some(item) = self.block_map(entry, &item_schema, &at, skip) {
                        table.insert(key, Value::Map(item));
                    }
                    continue;
                }
                let at = path.entry(list.len());
                self.spans.name(at.clone(), entry.span);
                let Some(mut item) = self.block_map(entry, &item_schema, &at, skip) else {
                    continue;
                };
                if let (Some(key), Some(key_field)) = (key, shape.key_field) {
                    if item.contains_key(key_field) {
                        // The place of the setting that names the entry a second time, in the file that wrote it.
                        let written = entry
                            .child(key_field)
                            .map(|child| child.span)
                            .or_else(|| entry.prop(key_field).map(|prop| prop.span))
                            .unwrap_or(entry.span);
                        self.error(
                            written,
                            format!(
                                "the key \"{key}\" and `{key_field}` both name this entry's {key_field}; write one"
                            ),
                        );
                        continue;
                    }
                    self.spans
                        .value(at.key(key_field), entry.args.first().map_or(entry.span, |arg| arg.span));
                    let number = shape.key_integer.then(|| key.parse::<i64>().ok()).flatten();
                    item.insert(
                        key_field.to_owned(),
                        number.map_or_else(|| Value::String(key), Value::Integer),
                    );
                }
                list.push(Value::Map(item));
            }
        }
        Some(if map_shape {
            Value::Map(table)
        } else {
            Value::List(list)
        })
    }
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

/// Core sections that are gone, with the bundled plugin whose block holds what they held and the node that block takes. A file
/// that still writes one gets a warning naming the new place, and the section is dropped.
const REMOVED_CORE_SECTIONS: &[(&str, &str, &str)] = &[("workspaces", "workspace-switcher", "workspace")];

/// Lowers the merged tree of `loaded`, which [`read`] merged with the schema's collections and core sections: there is no other
/// way in, so no tree is lowered without the merge of a collection's entries and its check for an entry written twice.
fn lower(loaded: &Loaded) -> Lowered {
    let mut core: Vec<&Node> = Vec::new();
    let mut foreign: Vec<&Node> = Vec::new();
    let mut lowerer = Lowerer {
        spans: SpanTable::default(),
        diagnostics: Vec::new(),
        plugin_mode: false,
    };
    for node in &loaded.nodes {
        if let Some((_, plugin, item)) = REMOVED_CORE_SECTIONS.iter().find(|(name, _, _)| *name == node.name) {
            lowerer.diagnostics.push(Diagnostic::warning(
                Some(node.span),
                format!(
                    "`{name}` is a removed section, and it does nothing: it moved to the bundled `{plugin}` plugin's block, \
                     `{plugin} {{ {item} ... }}`",
                    name = node.name
                ),
            ));
            continue;
        }
        match node.name.as_str() {
            "plugins" => lowerer.error(
                node.span,
                "`plugins` is not a section: a plugin is set up in a section of its own name, as in `overview false` to turn a bundled plugin off or `my-plugin { path \"…\" }` to load one".to_owned(),
            ),
            "plugin-sections" => lowerer.error(
                node.span,
                "`plugin-sections` is the name the document keeps plugin sections under; use another name".to_owned(),
            ),
            name if TOP_LEVEL_KEYS.contains(&name) => core.push(node),
            _ => foreign.push(node),
        }
    }
    // A removed key of a core section is a warning that names where its setting lives now, and is dropped before validation, so
    // an old configuration still loads.
    let cleaned: Vec<Cow<'_, Node>> = core
        .iter()
        .map(|node| without_removed(node, &mut lowerer.diagnostics))
        .collect();
    let core: Vec<&Node> = cleaned.iter().map(Cow::as_ref).collect();
    let mut document = BTreeMap::new();
    lowerer.children(&core, &[], &Path::root(), &mut document);

    // Plugin sections: the reserved keys are read and checked by `gnoblin-kdl`; every other key is the plugin's and is kept,
    // lowered without a schema.
    let mut not_plugins: Vec<&str> = TOP_LEVEL_KEYS.to_vec();
    not_plugins.extend(["plugins", "plugin-sections"]);
    not_plugins.extend(REMOVED_CORE_SECTIONS.iter().map(|(name, _, _)| *name));
    let plugins = gnoblin_kdl::read_sections(&loaded.nodes, &not_plugins, &loaded.sources, &mut lowerer.diagnostics);
    lowerer.plugin_mode = true;
    let root = Path::root().key("plugin-sections");
    let mut sections = BTreeMap::new();
    let mut blocks: Vec<Node> = Vec::new();
    // A name written as a block as well as a shorthand (`a true` and `a "key" { }`) has one table, made by the block; the
    // shorthand's `enabled` is put in it below.
    let block_names: Vec<&str> = foreign
        .iter()
        .filter(|node| node.children.is_some() || !node.props.is_empty())
        .map(|node| node.name.as_str())
        .collect();
    for node in &foreign {
        match &node.children {
            // `visual-bell type="frame-flash"`: each property is a key of the block (`gnoblin_kdl::property_key`).
            None if !node.props.is_empty() && node.args.is_empty() => {
                let mut own = (*node).clone();
                own.props = Vec::new();
                own.children = Some(
                    node.props
                        .iter()
                        .filter(|prop| !RESERVED_KEYS.contains(&prop.name.as_str()))
                        .map(gnoblin_kdl::property_key)
                        .collect(),
                );
                blocks.push(own);
            }
            // `overview false`: only the reserved key `enabled`, filled in below.
            None => {
                lowerer.spans.name(root.key(&node.name), node.span);
                if !block_names.contains(&node.name.as_str()) {
                    sections.insert(node.name.clone(), Value::Map(BTreeMap::new()));
                }
            }
            Some(children) => {
                let mut own = (*node).clone();
                own.children = Some(
                    children
                        .iter()
                        .filter(|child| {
                            let key = child.name.as_str();
                            !RESERVED_KEYS.contains(&key) && !REMOVED_KEYS.contains(&key)
                        })
                        .cloned()
                        .collect(),
                );
                blocks.push(own);
            }
        }
    }
    let block_refs: Vec<&Node> = blocks.iter().collect();
    lowerer.children(&block_refs, &[], &root, &mut sections);
    for section in &plugins {
        if let Some(Value::Map(map)) = sections.get_mut(&section.name) {
            insert_reserved(map, section);
        }
    }
    let mut seen: Vec<&str> = Vec::new();
    // `plugin-sections` is the document's own name for the table and is refused as a section name, so it is not a suggestion.
    let known: Vec<&str> = TOP_LEVEL_KEYS
        .iter()
        .copied()
        .filter(|name| *name != "plugin-sections")
        .chain(BUNDLED.iter().copied())
        .collect();
    for node in &foreign {
        let name = node.name.as_str();
        if seen.contains(&name) || BUNDLED.contains(&name) {
            continue;
        }
        seen.push(name);
        if let Some(near) = suggest(name, known.iter().copied()) {
            lowerer.diagnostics.push(Diagnostic::warning(
                Some(node.span),
                format!("`{name}` is no core section and no bundled plugin has that name; did you mean `{near}`?"),
            ));
        }
    }
    if !sections.is_empty() {
        document.insert("plugin-sections".to_owned(), Value::Map(sections));
    }
    Lowered {
        value: Value::Map(document),
        spans: lowerer.spans,
        plugins,
        diagnostics: lowerer.diagnostics,
    }
}

/// What to write instead of a removed key, given the removed line.
pub type Instead = fn(&Node) -> String;

/// The keys a core section once had and has no more: section, key, and what to write instead, given the removed line. One in a
/// section is a warning that says what to write, and the line is dropped, so a configuration written for an older Gnoblin
/// still loads.
pub const REMOVED_CORE_KEYS: &[(&str, &str, Instead)] = &[
    ("compositor", "blur", |_| {
        "the blur behind windows is the bundled `blur` plugin's, set in a section of its own name (`blur { radius 12 }`, or \
         `blur false` for none)"
            .to_owned()
    }),
    ("compositor", "visual-bell", |line| {
        format!(
            "the visual bell is the bundled plugin `visual-bell`, off until its section exists: write `visual-bell {}` at the \
             top level",
            first_value(line).unwrap_or_else(|| "true".to_owned())
        )
    }),
    ("compositor", "visual-bell-type", |line| {
        format!(
            "the visual bell is the bundled plugin `visual-bell`: write `visual-bell type={}` at the top level (it turns the \
             flash on)",
            first_value(line).unwrap_or_else(|| "\"fullscreen-flash\"".to_owned())
        )
    }),
    ("window-management", "focus-mode", to_window_state),
    ("window-management", "focus-new-windows", to_window_state),
    ("window-management", "focus-change-on-pointer-rest", to_window_state),
    ("window-management", "raise-on-click", to_window_state),
    ("window-management", "auto-raise", to_window_state),
    ("window-management", "auto-raise-delay", to_window_state),
    ("window-management", "edge-tiling", to_window_state),
    ("window-management", "constrain-drag-to-work-area", to_window_state),
    ("window-management", "action-double-click-titlebar", to_window_state),
    ("window-management", "action-middle-click-titlebar", to_window_state),
    ("window-management", "action-right-click-titlebar", to_window_state),
    ("window-management", "attach-modal-dialogs", |_| {
        "it never had an effect, and no plugin reads it".to_owned()
    }),
];

/// What to write instead of a `window-management` key that moved to the bundled `window-state` plugin's block.
fn to_window_state(line: &Node) -> String {
    format!(
        "`{key}` is the bundled `window-state` plugin's setting now: write `window-state {{ {key} {value} }}` at the top level",
        key = line.name,
        value = first_value(line).unwrap_or_else(|| "...".to_owned())
    )
}

/// The first argument of `line`, written as KDL.
fn first_value(line: &Node) -> Option<String> {
    Some(match &line.args.first()?.value {
        Scalar::Str(text) => format!("{text:?}"),
        Scalar::Bool(flag) | Scalar::Bare(flag) => flag.to_string(),
        Scalar::Int(number) => number.to_string(),
        other => format!("{other:?}"),
    })
}

/// `node`, a core section, without its [removed keys](REMOVED_CORE_KEYS), with a warning for each; `node` itself when it
/// writes none.
fn without_removed<'n>(node: &'n Node, diagnostics: &mut Vec<Diagnostic>) -> Cow<'n, Node> {
    let removed = |child: &Node| {
        REMOVED_CORE_KEYS
            .iter()
            .find(|(section, key, _)| *section == node.name && *key == child.name)
    };
    let Some(children) = &node.children else {
        return Cow::Borrowed(node);
    };
    let mut dropped = false;
    for child in children {
        if let Some((section, key, instead)) = removed(child) {
            dropped = true;
            diagnostics.push(Diagnostic::warning(
                Some(child.span),
                format!(
                    "`{section}.{key}` is a removed key, and this line does nothing: {}; then delete this line",
                    instead(child)
                ),
            ));
        }
    }
    if !dropped {
        return Cow::Borrowed(node);
    }
    let mut kept = node.clone();
    kept.children = Some(
        children
            .iter()
            .filter(|child| removed(child).is_none())
            .cloned()
            .collect(),
    );
    Cow::Owned(kept)
}

/// The host's keys of a plugin section, as the document keeps them beside the plugin's own.
fn insert_reserved(map: &mut BTreeMap<String, Value>, section: &PluginSection) {
    if let Some(flag) = section.enabled {
        map.insert("enabled".to_owned(), Value::Bool(flag));
    }
    if let Some(path) = &section.path {
        map.insert("path".to_owned(), Value::string(path.clone()));
    }
}

/// A `config.kdl` read, lowered and validated.
#[derive(Debug)]
pub struct Document {
    /// The files and the merged tree.
    pub loaded: Loaded,
    /// The lowered document. Empty when a file could not be read.
    pub value: Value,
    /// Where each value was written.
    pub spans: SpanTable,
    /// The plugin sections, in the order they were first written. Empty when a file could not be read.
    pub plugins: Vec<PluginSection>,
    /// Every problem found before validation: reading, merging, lowering and the plugin sections, errors and warnings, in
    /// the order they were found.
    pub diagnostics: Vec<Diagnostic>,
    /// The validated document, or `None` when [`Document::diagnostics`] holds an error and validation was not attempted.
    pub config: Option<Result<Config, Report>>,
}

/// Reads the file at `path` and everything it includes, and validates the result. The merge is given the schema's collections
/// and core sections whatever `options` says.
#[must_use]
pub fn read(path: &FilePath, options: &Options) -> Document {
    read_opened(path, gnoblin_kdl::open(path).as_ref(), options)
}

/// [`read`], with the file at `path` already opened by [`gnoblin_kdl::open`]: it is read through that descriptor, so the
/// caller knows which file the document came from whatever happens to the name meanwhile.
#[must_use]
pub fn read_opened(path: &FilePath, opened: Result<&std::fs::File, &std::io::Error>, options: &Options) -> Document {
    let options = Options {
        collections: collection_of,
        core: TOP_LEVEL_KEYS,
        ..options.clone()
    };
    let loaded = gnoblin_kdl::load_opened(path, opened, &options);
    let mut diagnostics = loaded.diagnostics.clone();
    if loaded.has_errors() {
        return Document {
            loaded,
            value: Value::Map(BTreeMap::new()),
            spans: SpanTable::default(),
            diagnostics,
            plugins: Vec::new(),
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
        plugins: lowered.plugins,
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

    /// Every plugin the document sets up and every bundled one, in load order (see [`gnoblin_kdl::PluginSet`]). A document whose
    /// files could not be read has the bundled plugins alone.
    #[must_use]
    pub fn plugin_set(&self) -> gnoblin_kdl::PluginSet {
        gnoblin_kdl::PluginSet::new(&self.plugins, BUNDLED)
    }

    /// A problem of validation with the place its setting was written in front of it.
    #[must_use]
    pub fn describe(&self, problem: &Problem) -> String {
        let found = match problem.fault {
            Fault::UnknownKey { .. } => self.spans.nearest_name(&problem.path),
            _ => self.spans.nearest(&problem.path),
        };
        match found {
            Some(span) => format!("{}: {problem}", self.loaded.sources.locate(span)),
            None => problem.to_string(),
        }
    }

    /// Every message, errors and warnings, each as `severity: file:line:column: text`.
    #[must_use]
    pub fn messages(&self) -> Vec<String> {
        let mut messages: Vec<String> = self
            .diagnostics
            .iter()
            .map(|found| found.render_with_severity(&self.loaded.sources))
            .collect();
        if let Some(Err(report)) = &self.config {
            messages.extend(
                report
                    .problems()
                    .iter()
                    .map(|problem| format!("error: {}", self.describe(problem))),
            );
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

/// The document a process that starts before the compositor has accepted anything reads: the document the session starts
/// from. That is the `config.kdl` the environment locates, read as a login reads it (a section with a problem is dropped and the
/// rest is used); else the last accepted document `store` keeps for it. `None` when there is neither.
///
/// A document kept for another configuration file is no document for this one, the same as a document that was never kept.
///
/// # Errors
///
/// A human-readable description when there is a document that cannot be read.
pub fn startup_document(store: Option<&Store>, environment: &Environment) -> Result<Option<Config>, String> {
    let Ok(path) = locate(environment) else {
        return Ok(None);
    };
    let options = Options {
        home: environment.home.clone(),
        ..Options::default()
    };
    // A file that cannot be read at all falls back to what was last accepted.
    if path.exists() {
        let document = read(path.path(), &options);
        if let Some(config) = document.accepted() {
            return Ok(Some(config.clone()));
        }
        if let Some(salvaged) = document.salvage() {
            return Ok(Some(salvaged.config));
        }
    }
    let Some(store) = store else {
        return Ok(None);
    };
    match store.load(path.path()) {
        Ok(stored) => Ok(Some(stored.config)),
        Err(error) if error.is_absent() || error.is_other_source() => Ok(None),
        Err(error) => Err(format!("configuration not readable: {error}")),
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
