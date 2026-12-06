//! The merge: how the expanded nodes become one tree.
//!
//! The includes are expanded in place first, so the nodes are one stream in the order they are written: an included file's
//! nodes stand where its `include` line does. The merge applies that stream to an empty tree, one node after the other, with
//! one rule at every depth:
//!
//! | Node                                        | Rule                                                                   |
//! | ------------------------------------------- | ---------------------------------------------------------------------- |
//! | Block (children, no key)                    | Merged with a block of the same name, child by child                   |
//! | Keyed block (children, one argument)        | Merged with a block of the same name and key, child by child           |
//! | Leaf (no children)                          | Replaces the earlier node of the same name whole                       |
//! | In a plugin section, a leaf                 | See [Plugin sections](#plugin-sections): a list in one stretch of a file, replaced whole by a later stretch |
//! | A leaf over a block, or a block over a leaf | The later node replaces the earlier whole                              |
//! | An entry of a collection                    | Merged with the entry of the same key, whichever form wrote either     |
//! | Top level, a plugin section: `name true` or `name false`, and a block `name { … }` | The leaf is the block `name { enabled true }` and the two merge |
//!
//! A merged node stays where it first appeared, and takes the place (span), the name and the key of the node that wrote it last,
//! so every value names the file and line that wrote it last. There is no way to delete an earlier node: a thing is turned off
//! with its own setting (`enabled false` on a plugin), which a later file can set.
//!
//! # Collections
//!
//! The syntax alone cannot tell that `output "DP-1" { … }` and the `DP-1 { … }` in `output { … }` are one entry: that is the
//! schema's, which the caller passes as [`Collections`]. An entry of a collection is written in one of two forms, as a keyed node
//! beside the collection (`output "DP-1" { … }`, `source "gb" { … }` in `input-sources`) or as a child of the block of the
//! collection's name (`output { DP-1 { … } }`, `sources { source "gb" { … } }`). The merge puts every entry in that block, so
//! the two forms are one: an entry's key is its first argument, or in a table of entries its name, and an entry merges with the
//! entry of the same key like a block. In a table, an entry with a name of its own takes no argument: `DP-1 "DP-2" { … }` in
//! `output { … }` names the entry twice, and is an error before it can merge with the entry `DP-2`. A key is a string or a
//! whole number (`"1"` and `1` are one key); any other value is an error, so `output false` is no output named "false". The
//! block of the collection's name holds entries only: a property on it is an error, and the leaf `output` with nothing else
//! is the collection with no entries.
//!
//! An entry with a key written twice in one stretch of a file (between two `include` lines, or before the first or after the
//! last) is an error: one of the two is a mistake. Written again after an `include` line, it is applied over what came before,
//! the include's nodes too, which is how `config.kdl` overrides a drop-in it includes.
//!
//! An entry of a list with no key merges with the one of the same name; a node with no key beside a table of entries is left
//! where it is, for the reader of the tree to refuse. `name "inherit"`, where the collection takes it, is a leaf that replaces
//! the collection's block whole.
//!
//! The last rule of the table is the plugin section's shorthand (`overview false` is `overview { enabled false }`, see
//! [`crate::plugins`]): a shorthand written after a section's block sets its `enabled` and keeps the rest of the block, and a block
//! written after a shorthand has the shorthand's `enabled` under it. Two shorthands are two leaves, and the later replaces the
//! earlier. A core section, one the caller names in [`crate::Options::core`], has no shorthand: there `keyring false` is a leaf
//! like any other, and replaces a block or is replaced by one.
//!
//! A block has no properties and no argument but its key (the loader refuses them), so a merge has nothing to do with them; a
//! leaf that replaces another brings its own.
//!
//! # Plugin sections
//!
//! A plugin has no schema to say which of its keys are settings and which are lists, so inside a plugin section (at any depth
//! below the section's name) a leaf follows the stretch it is written in, a stretch being as above the part of one file between
//! two `include` lines:
//!
//! 1. Leaves of one name written in one stretch are all kept, in the order written: `workspace "a"` and `workspace "b"` are a
//!    list of two. Written twice, `radius 5` and `radius 10` are kept too; the plugin's reader of one setting refuses the pair
//!    with both lines (`gnoblin_core::config::Block::get`).
//! 2. A leaf of a name written in a later stretch (another file, or after an `include` line) replaces every earlier leaf of
//!    that name, which is how `config.kdl` overrides a setting or a whole list of a drop-in it includes. It stands where the
//!    first of them stood.
//! 3. A leaf with a string key and properties (`gesture "mute" fingers=3`), the property form of a keyed block, is an entry
//!    known by its key: one of another key stays apart, one of the same key replaces it whole. Blocks merge as above, a keyed
//!    block with the block of the same name and key, so `rule "web" { … }` in a drop-in and in `config.kdl` are one rule.
//! 4. The host's keys of a section, `enabled` and `path` ([`crate::plugins::RESERVED_KEYS`]), are one setting each: a later
//!    leaf replaces the earlier one, as in a core section.
//!
//! A leaf is never known by an argument that is not a string, so `radius 5` is the setting `radius`, not an entry keyed `5`. A
//! leaf replaces an earlier block of its name with no key whole, and such a block replaces an earlier leaf, in any stretch.

use std::collections::HashMap;

use crate::ast::{Node, Scalar};
use crate::diagnostic::Diagnostic;
use crate::load::Options;
use crate::source::{FileId, Span};

/// A collection of the schema: the block whose children are its entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Collection {
    /// The name of the block that holds the entries (`output`, `sources`).
    pub field: String,
    /// The name of one entry written with its key as the argument: the singular of `field` when the schema has one (`shortcut`
    /// in `shortcuts`, `source` in `sources`), `field` otherwise (`output`).
    pub singular: String,
    /// Whether an entry with no argument is keyed by its name (`DP-1 { … }` in `output { … }`): true for a table of entries,
    /// false for a list.
    pub keyed_by_name: bool,
    /// Whether `field "inherit"` may stand for the entries.
    pub inherit: bool,
}

/// The schema's collections: `collections(path, name)` is the collection that a node `name` in the block at `path` belongs to,
/// if it belongs to one. `path` is the names of the blocks above the node, with `*` for an entry of a collection
/// (`["input", "tablets", "*"]`).
pub type Collections = fn(&[String], &str) -> Option<Collection>;

/// No collections: the merge by syntax alone.
#[must_use]
pub fn no_collections(_: &[String], _: &str) -> Option<Collection> {
    None
}

/// Applies `stream` in order to an empty tree, by the rules above, with the collections and core sections of `options`.
/// `includes` are the `include` lines that were expanded. A problem is pushed to `diagnostics`.
pub(crate) fn merge_all(
    stream: Vec<Node>,
    options: &Options,
    includes: &[Span],
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<Node> {
    let mut merger = Merger {
        collections: options.collections,
        core: options.core,
        diagnostics,
        written: HashMap::new(),
        leaf_writers: HashMap::new(),
        stretch: 0,
    };
    let mut merged: Vec<Node> = Vec::new();
    for node in stream {
        merger.stretch = includes
            .iter()
            .filter(|include| include.file == node.span.file && include.start < node.span.start)
            .count();
        merger.top(&mut merged, node);
    }
    merged
}

/// Where the merge is: the schema path the collections are asked about, and the place of the block, keys included, under which
/// the files that wrote each entry are kept.
#[derive(Clone, Default)]
struct Here {
    schema: Vec<String>,
    place: Vec<String>,
}

impl Here {
    /// Inside the block `name` with the key `key`.
    fn block(&self, name: &str, key: Option<&str>) -> Here {
        let mut here = self.clone();
        here.schema.push(name.to_owned());
        here.place.push(match key {
            Some(key) => format!("{name}\0{key}"),
            None => name.to_owned(),
        });
        here
    }

    /// Inside the entry `key` of the collection `field`.
    fn entry(&self, field: &str, key: &str) -> Here {
        let mut here = self.clone();
        here.schema.extend([field.to_owned(), "*".to_owned()]);
        here.place.extend([field.to_owned(), key.to_owned()]);
        here
    }
}

/// What an entry of a collection is known by.
#[derive(Clone, PartialEq, Eq)]
enum EntryId {
    /// Its key: the first argument, or the name in a table of entries.
    Key(String),
    /// Its name: an entry of a list with no key.
    Name(String),
}

struct Merger<'a> {
    collections: Collections,
    /// The core sections: every other top-level name is a plugin section's.
    core: &'static [&'static str],
    diagnostics: &'a mut Vec<Diagnostic>,
    /// The stretches of files that wrote each entry with a key, by the place of the entry.
    written: HashMap<Vec<String>, Vec<(FileId, usize)>>,
    /// The file and stretch that wrote each leaf of a plugin section in the tree, by its place: a leaf of a later stretch replaces
    /// the leaves of its name an earlier one wrote, and one of the same stretch is listed beside them.
    leaf_writers: HashMap<Span, (FileId, usize)>,
    /// The stretch of the file of the top-level node being applied: how many `include` lines of that file stand before it. The
    /// node's descendants are in the same file and stretch.
    stretch: usize,
}

impl Merger<'_> {
    /// A top-level node: a shorthand and a block of one plugin section are merged as the shorthand's block.
    fn top(&mut self, target: &mut Vec<Node>, node: Node) {
        let plugin = !self.core.contains(&node.name.as_str());
        let earlier = target.iter_mut().find(|earlier| {
            plugin && earlier.name == node.name && key_of(earlier).is_none() && key_of(&node).is_none()
        });
        let node = match earlier {
            Some(earlier) if is_block(earlier) && is_shorthand(&node) => as_block(node),
            Some(earlier) if is_shorthand(earlier) && is_block(&node) => {
                *earlier = as_block(earlier.clone());
                node
            }
            _ => node,
        };
        self.one(target, node, &Here::default());
    }

    /// Applies `node` to the children `target` of the block at `here`.
    fn one(&mut self, target: &mut Vec<Node>, node: Node, here: &Here) {
        match (self.collections)(&here.schema, &node.name) {
            // A node with no key beside a table of entries is no entry; the reader of the tree refuses it.
            Some(collection)
                if !(collection.keyed_by_name && node.name != collection.field && node.args.is_empty()) =>
            {
                self.collection(target, node, &collection, here);
            }
            _ => self.plain(target, node, here),
        }
    }

    fn plain(&mut self, target: &mut Vec<Node>, node: Node, here: &Here) {
        // In a plugin section a leaf with a key and properties (`gesture "mute" fingers=3`) is the property form of a keyed
        // block: it is known by its key too, so two of them with different keys are two entries, not one leaf replacing another.
        let plugin = here
            .schema
            .first()
            .is_some_and(|section| !self.core.contains(&section.as_str()));
        if plugin && is_listed_leaf(&node, here) {
            self.listed_leaf(target, node);
            return;
        }
        let key_here = |node: &Node| if plugin { entry_key_of(node) } else { key_of(node) };
        let key = key_here(&node);
        let inner = here.block(&node.name, key.as_deref());
        let position = target
            .iter()
            .position(|earlier| earlier.name == node.name && key_here(earlier) == key);
        match position {
            None => {
                let node = self.settle(node, &inner);
                target.push(node);
            }
            Some(index) if target[index].children.is_some() && node.children.is_some() => {
                self.merge_block(&mut target[index], node, &inner);
            }
            Some(index) => {
                let name = node.name.clone();
                target[index] = self.settle(node, &inner);
                // A block with no key over a list of leaves of its name replaces the whole list.
                if plugin && target[index].children.is_some() {
                    let mut at = 0;
                    target.retain(|earlier| {
                        at += 1;
                        at - 1 == index
                            || !(earlier.name == name && earlier.children.is_none() && entry_key_of(earlier).is_none())
                    });
                }
            }
        }
    }

    /// Applies a leaf of a plugin section that is neither keyed nor the host's (see the module's "Plugin sections"): it replaces a
    /// block of its name with no key, or every leaf of its name an earlier stretch wrote, and is listed beside the leaves of its
    /// name its own stretch wrote.
    fn listed_leaf(&mut self, target: &mut Vec<Node>, node: Node) {
        let writer = (node.span.file, self.stretch);
        if let Some(index) = target
            .iter()
            .position(|earlier| earlier.name == node.name && earlier.children.is_some() && key_of(earlier).is_none())
        {
            self.leaf_writers.insert(node.span, writer);
            target[index] = node;
            return;
        }
        let stale: Vec<usize> = target
            .iter()
            .enumerate()
            .filter(|(_, earlier)| {
                earlier.name == node.name
                    && earlier.children.is_none()
                    && entry_key_of(earlier).is_none()
                    && self.leaf_writers.get(&earlier.span) != Some(&writer)
            })
            .map(|(index, _)| index)
            .collect();
        self.leaf_writers.insert(node.span, writer);
        match stale.split_first() {
            Some((&first, rest)) => {
                target[first] = node;
                for &index in rest.iter().rev() {
                    target.remove(index);
                }
            }
            None => target.push(node),
        }
    }

    /// Applies `node`, which writes the collection `collection` or one entry of it.
    fn collection(&mut self, target: &mut Vec<Node>, node: Node, collection: &Collection, here: &Here) {
        let field = collection.field.as_str();
        let holds = |earlier: &Node| earlier.name == field && (earlier.args.is_empty() || is_inherit(earlier));
        if collection.inherit && node.name == field && is_inherit(&node) {
            match target.iter().position(holds) {
                Some(index) => target[index] = node,
                None => target.push(node),
            }
            return;
        }
        let span = node.span;
        let entries = if node.name == field && node.args.is_empty() {
            // The collection itself, which holds entries and nothing else.
            if let Some(prop) = node.props.first() {
                self.diagnostics.push(Diagnostic::error(
                    Some(prop.span),
                    format!(
                        "properties are not allowed on `{field}`: its entries go in a block, as in `{field} {{ … }}`"
                    ),
                ));
                return;
            }
            node.children.unwrap_or_default()
        } else {
            vec![node]
        };
        let index = match target.iter().position(holds) {
            Some(index) if target[index].children.is_some() => index,
            found => {
                let block = Node {
                    name: field.to_owned(),
                    ty: None,
                    span,
                    args: Vec::new(),
                    props: Vec::new(),
                    children: Some(Vec::new()),
                };
                match found {
                    Some(index) => {
                        target[index] = block;
                        index
                    }
                    None => {
                        target.push(block);
                        target.len() - 1
                    }
                }
            }
        };
        let block = &mut target[index];
        block.span = span;
        let mut children = block.children.take().unwrap_or_default();
        for entry in entries {
            self.entry(&mut children, entry, collection, here);
        }
        target[index].children = Some(children);
    }

    /// Applies the entry `node` to the entries `target` of `collection`.
    fn entry(&mut self, target: &mut Vec<Node>, node: Node, collection: &Collection, here: &Here) {
        if let Some(arg) = node.args.first()
            && !matches!(arg.value, Scalar::Str(_) | Scalar::Int(_))
        {
            let kind = match arg.value {
                Scalar::Float(_) => "a number with a fraction",
                ref other => other.kind(),
            };
            self.diagnostics.push(Diagnostic::error(
                Some(arg.span),
                format!(
                    "the key of an entry of `{}` is a string or a whole number, not {kind}",
                    collection.field
                ),
            ));
            return;
        }
        // In a table an entry is named by its name, or by its argument when its name is the collection's own (`output
        // "DP-1"`, `shortcut "files"`). A name and an argument both are two keys: refused here, before the entry is matched
        // by its argument and merged with the entry that argument names, which would take its settings and lose its name.
        if collection.keyed_by_name
            && let Some(arg) = node.args.first()
            && node.name != collection.field
            && node.name != collection.singular
        {
            self.diagnostics.push(Diagnostic::error(
                Some(arg.span),
                format!(
                    "`{}` and \"{}\" both name this entry of `{}`; write one",
                    node.name,
                    arg.value.key_text(),
                    collection.field
                ),
            ));
            return;
        }
        let wanted = identity(&node, collection);
        let key = match &wanted {
            EntryId::Key(key) | EntryId::Name(key) => key.clone(),
        };
        let inner = here.entry(&collection.field, &key);
        if let EntryId::Key(key) = &wanted {
            let files = self.written.entry(inner.place.clone()).or_default();
            let writer = (node.span.file, self.stretch);
            if files.contains(&writer) {
                self.diagnostics.push(Diagnostic::error(
                    Some(node.span),
                    format!("`{key}` is written twice in `{}`", collection.field),
                ));
                return;
            }
            files.push(writer);
        }
        let position = target
            .iter()
            .position(|earlier| identity(earlier, collection) == wanted);
        match position {
            None => {
                let node = self.settle(node, &inner);
                target.push(node);
            }
            Some(index) if target[index].children.is_some() && node.children.is_some() => {
                self.merge_block(&mut target[index], node, &inner);
            }
            Some(index) => target[index] = self.settle(node, &inner),
        }
    }

    /// Merges the block `later` into the block `earlier`, child by child. The merged block takes `later`'s name, key and place:
    /// a block has no argument but its key.
    fn merge_block(&mut self, earlier: &mut Node, later: Node, inner: &Here) {
        earlier.name = later.name;
        earlier.ty = later.ty;
        earlier.span = later.span;
        earlier.args = later.args;
        let mut children = earlier.children.take().unwrap_or_default();
        for child in later.children.unwrap_or_default() {
            self.one(&mut children, child, inner);
        }
        earlier.children = Some(children);
    }

    /// A node that goes in as it is: its own children are applied in turn, so a key written twice inside one block is one node.
    fn settle(&mut self, mut node: Node, inner: &Here) -> Node {
        if let Some(children) = node.children.take() {
            let mut merged = Vec::new();
            for child in children {
                self.one(&mut merged, child, inner);
            }
            node.children = Some(merged);
        }
        node
    }
}

/// What the entry `node` of `collection` is known by.
fn identity(node: &Node, collection: &Collection) -> EntryId {
    match node.args.first() {
        Some(arg) => EntryId::Key(arg.value.key_text()),
        None if collection.keyed_by_name => EntryId::Key(node.name.clone()),
        None => EntryId::Name(node.name.clone()),
    }
}

/// `name "inherit"`: the word in place of a collection's entries.
fn is_inherit(node: &Node) -> bool {
    node.children.is_none()
        && node.props.is_empty()
        && matches!(node.args.as_slice(), [arg] if arg.value.as_str() == Some("inherit"))
}

/// A block with no key.
fn is_block(node: &Node) -> bool {
    node.children.is_some() && node.args.is_empty()
}

/// `name true` or `name false`: one value that casts to a boolean, no property, no block.
fn is_shorthand(node: &Node) -> bool {
    node.children.is_none()
        && node.props.is_empty()
        && matches!(node.args.as_slice(), [arg] if arg.value.flag().is_ok())
}

/// The shorthand `name value` as the block `name { enabled value }`.
fn as_block(mut node: Node) -> Node {
    let value = node.args.remove(0);
    node.children = Some(vec![Node {
        name: "enabled".to_owned(),
        ty: None,
        span: value.span,
        args: vec![value],
        props: Vec::new(),
        children: None,
    }]);
    node
}

/// The key of a node: its first argument, when it is a block.
fn key_of(node: &Node) -> Option<String> {
    let first = node.args.first()?;
    node.children.is_some().then(|| first.value.key_text())
}

/// The key of a node in a plugin section: its first argument when it is a block, or its first argument when that is a string and
/// it has properties. A leaf is never known by a number or a boolean: `radius 5` is the setting `radius`.
fn entry_key_of(node: &Node) -> Option<String> {
    let first = node.args.first()?;
    if node.children.is_some() {
        return Some(first.value.key_text());
    }
    match first.value {
        Scalar::Str(_) if !node.props.is_empty() => Some(first.value.key_text()),
        _ => None,
    }
}

/// A leaf of a plugin section that is listed by the stretch that writes it: no key, and not one of the host's keys of the section.
fn is_listed_leaf(node: &Node, here: &Here) -> bool {
    let host = here.schema.len() == 1 && crate::plugins::RESERVED_KEYS.contains(&node.name.as_str());
    node.children.is_none() && entry_key_of(node).is_none() && !host
}
