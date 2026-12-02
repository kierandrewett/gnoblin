//! The merge: how the expanded node list becomes one tree. It reads the syntax and nothing else, so an offline check and a
//! running session merge one way, with or without any plugin's schema.
//!
//! | Node                         | Rule                                                                                   |
//! | ---------------------------- | -------------------------------------------------------------------------------------- |
//! | Block (children, no key)     | Merged with a block of the same name, child by child                                   |
//! | Keyed block (children, first argument) | Merged with a block of the same name and key                                 |
//! | Leaf (no children)           | A later leaf of the same name replaces it whole                                        |
//! | A leaf over a block, or a block over a leaf | The later node replaces the earlier whole                               |
//!
//! A merged node keeps the place where it first appeared. `reset=#true` on a block drops what the earlier block held and
//! applies its own content; on a leaf it is an error. `remove=#true` deletes the earlier node of that name and key and says
//! nothing else: a node that also has properties, children or more than a key is an error, and one that finds nothing to
//! delete does nothing. `remove=#false` and `reset=#false` are read and dropped. `reset` and `remove` are read by the merge
//! and never reach a consumer, so no plugin section may use them as a property name.
//!
//! Entries of the `plugins` block follow one more rule: a later entry of a name merges its properties and children into the
//! earlier one, leaf or block, so `focus-dim watch=#true` in a drop-in does not wipe the `path=` the main file gave it.

use crate::ast::{Node, Prop, Scalar};
use crate::diagnostic::Diagnostic;
use crate::plugins;
use crate::source::Span;

/// A node removed with `remove=#true`, for a message that says where a section's plugin went.
#[derive(Clone, Debug, PartialEq)]
pub struct Removal {
    /// The names of the nodes the removed node was inside, outermost first.
    pub parents: Vec<String>,
    /// The name of the removed node.
    pub name: String,
    /// Where the `remove=#true` is written.
    pub span: Span,
}

pub(crate) struct Merger<'a> {
    pub(crate) diagnostics: &'a mut Vec<Diagnostic>,
    pub(crate) removed: &'a mut Vec<Removal>,
}

impl Merger<'_> {
    pub(crate) fn merge_all(&mut self, incoming: Vec<Node>) -> Vec<Node> {
        let mut merged = Vec::new();
        self.merge_list(&mut merged, incoming, &[]);
        merged
    }

    fn merge_list(&mut self, target: &mut Vec<Node>, incoming: Vec<Node>, parents: &[String]) {
        for node in incoming {
            self.merge_one(target, node, parents);
        }
    }

    /// Reads and drops `reset` and `remove`.
    fn control(&mut self, node: &mut Node) -> (bool, bool) {
        let mut flags = [false, false];
        for (slot, name) in ["reset", "remove"].into_iter().enumerate() {
            let Some(index) = node.props.iter().position(|prop| prop.name == name) else {
                continue;
            };
            let prop: Prop = node.props.remove(index);
            match prop.value {
                Scalar::Bool(flag) => flags[slot] = flag,
                other => self.diagnostics.push(Diagnostic::error(
                    Some(prop.span),
                    format!("`{name}` must be #true or #false, not {}", other.kind()),
                )),
            }
        }
        (flags[0], flags[1])
    }

    fn merge_one(&mut self, target: &mut Vec<Node>, mut node: Node, parents: &[String]) {
        let at_plugins = parents == ["plugins"];
        if parents.is_empty() && node.name == "plugins" {
            let children = node
                .children
                .take()
                .map(|children| plugins::expand_stock(children, self.diagnostics));
            node.children = children;
        }
        let (reset, remove) = self.control(&mut node);
        let key = key_of(&node, remove, at_plugins);
        let position = target
            .iter()
            .position(|earlier| earlier.name == node.name && key_of(earlier, false, at_plugins) == key);

        if remove {
            if node.children.is_some() || !node.props.is_empty() || node.args.len() > usize::from(key.is_some()) {
                self.diagnostics.push(Diagnostic::error(
                    Some(node.span),
                    "a node with `remove=#true` takes nothing else but its first argument as a key".to_owned(),
                ));
                return;
            }
            self.removed.push(Removal {
                parents: parents.to_vec(),
                name: node.name.clone(),
                span: node.span,
            });
            if let Some(index) = position {
                target.remove(index);
            }
            return;
        }
        if reset && node.children.is_none() {
            self.diagnostics.push(Diagnostic::error(
                Some(node.span),
                format!("`reset=#true` applies to a block, and `{}` has none", node.name),
            ));
        }
        let mut inside = parents.to_vec();
        inside.push(node.name.clone());

        match position {
            None => {
                self.settle(&mut node, &inside);
                target.push(node);
            }
            Some(index) if reset && node.children.is_some() => {
                self.settle(&mut node, &inside);
                target[index] = node;
            }
            Some(index) if at_plugins => self.merge_entry(&mut target[index], node, &inside),
            Some(index) if target[index].children.is_some() && node.children.is_some() => {
                let earlier = &mut target[index];
                overlay_props(earlier, &node.props);
                // The key is the first argument and is the same on both sides; what follows it is replaced.
                if node.args.len() > 1 {
                    earlier.args.truncate(1);
                    earlier.args.extend(node.args.into_iter().skip(1));
                }
                let mut children = earlier.children.take().unwrap_or_default();
                self.merge_list(&mut children, node.children.unwrap_or_default(), &inside);
                earlier.children = Some(children);
            }
            Some(index) => {
                self.settle(&mut node, &inside);
                target[index] = node;
            }
        }
    }

    /// A node that goes in as it is: its own children are merged among themselves, so a key written twice inside one block
    /// is one node, and `reset` and `remove` inside it are read.
    fn settle(&mut self, node: &mut Node, inside: &[String]) {
        if let Some(children) = node.children.take() {
            let mut merged = Vec::new();
            self.merge_list(&mut merged, children, inside);
            node.children = Some(merged);
        }
    }

    fn merge_entry(&mut self, earlier: &mut Node, node: Node, inside: &[String]) {
        overlay_props(earlier, &node.props);
        if let Some(children) = node.children {
            let mut kept = earlier.children.take().unwrap_or_default();
            self.merge_list(&mut kept, children, inside);
            earlier.children = Some(kept);
        }
    }
}

/// The key of a node: its first argument, when it is a block, or a bare `remove` of one. A plugin entry has no key.
fn key_of(node: &Node, remove: bool, plugin_entry: bool) -> Option<String> {
    if plugin_entry {
        return None;
    }
    let first = node.args.first()?;
    (node.children.is_some() || remove).then(|| first.value.key_text())
}

fn overlay_props(earlier: &mut Node, later: &[Prop]) {
    for prop in later {
        match earlier.props.iter_mut().find(|existing| existing.name == prop.name) {
            Some(existing) => *existing = prop.clone(),
            None => earlier.props.push(prop.clone()),
        }
    }
}
