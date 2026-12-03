//! The merge: how the expanded node list becomes one tree. It reads the syntax and nothing else, so an offline check and a
//! running session merge one way, with or without any plugin's schema.
//!
//! | Node                         | Rule                                                                                   |
//! | ---------------------------- | -------------------------------------------------------------------------------------- |
//! | Block (children, no key)     | Merged with a block of the same name, child by child                                   |
//! | Keyed block (children, first argument) | Merged with a block of the same name and key                                 |
//! | Leaf (no children)           | A later leaf of the same name replaces it whole                                        |
//! | A leaf over a block, or a block over a leaf | The later node replaces the earlier whole                               |
//! | Top level: `name true` or `name false`, and a block `name { … }` | The leaf is the block `name { enabled true }` and the two merge |
//!
//! A merged node keeps the place where it first appeared. There is no way to delete an earlier node: a thing is turned off
//! with its own setting (`enabled false` on a plugin), which a later file can set.
//!
//! The last rule is the plugin section's shorthand (`overview false` is `overview { enabled false }`, see [`crate::plugins`]):
//! a shorthand written after a section's block sets its `enabled` and keeps the rest of the block, and a block written after a
//! shorthand has the shorthand's `enabled` under it. Two shorthands are two leaves, and the later replaces the earlier.
//!
//! A block has no properties (the loader refuses them), so a merge has nothing to do with them; a leaf that replaces another
//! brings its own.

use crate::ast::Node;

/// Merges `incoming` into one list by the rules above.
pub(crate) fn merge_all(incoming: Vec<Node>) -> Vec<Node> {
    let mut merged: Vec<Node> = Vec::new();
    for node in incoming {
        merge_top(&mut merged, node);
    }
    merged
}

/// A top-level node: a shorthand and a block of one name are merged as the shorthand's block.
fn merge_top(target: &mut Vec<Node>, node: Node) {
    let earlier = target
        .iter_mut()
        .find(|earlier| earlier.name == node.name && key_of(earlier).is_none() && key_of(&node).is_none());
    let node = match earlier {
        Some(earlier) if is_block(earlier) && is_shorthand(&node) => as_block(node),
        Some(earlier) if is_shorthand(earlier) && is_block(&node) => {
            *earlier = as_block(earlier.clone());
            node
        }
        _ => node,
    };
    merge_one(target, node);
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
        order: node.order,
    }]);
    node
}

fn merge_list(target: &mut Vec<Node>, incoming: Vec<Node>) {
    for node in incoming {
        merge_one(target, node);
    }
}

fn merge_one(target: &mut Vec<Node>, mut node: Node) {
    let key = key_of(&node);
    let position = target
        .iter()
        .position(|earlier| earlier.name == node.name && key_of(earlier) == key);
    match position {
        None => {
            settle(&mut node);
            target.push(node);
        }
        Some(index) if target[index].children.is_some() && node.children.is_some() => {
            let earlier = &mut target[index];
            // The key is the first argument and is the same on both sides; what follows it is replaced.
            if node.args.len() > 1 {
                earlier.args.truncate(1);
                earlier.args.extend(node.args.into_iter().skip(1));
            }
            let mut children = earlier.children.take().unwrap_or_default();
            merge_list(&mut children, node.children.unwrap_or_default());
            earlier.children = Some(children);
        }
        Some(index) => {
            settle(&mut node);
            target[index] = node;
        }
    }
}

/// A node that goes in as it is: its own children are merged among themselves, so a key written twice inside one block is one
/// node.
fn settle(node: &mut Node) {
    if let Some(children) = node.children.take() {
        let mut merged = Vec::new();
        merge_list(&mut merged, children);
        node.children = Some(merged);
    }
}

/// The key of a node: its first argument, when it is a block.
fn key_of(node: &Node) -> Option<String> {
    let first = node.args.first()?;
    node.children.is_some().then(|| first.value.key_text())
}
