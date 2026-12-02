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
//! A merged node keeps the place where it first appeared. There is no way to delete an earlier node: a thing is turned off
//! with its own setting (`enabled false` on a plugin), which a later file can set.
//!
//! A block has no properties (the loader refuses them), so a merge has nothing to do with them; a leaf that replaces another
//! brings its own.

use crate::ast::Node;

/// Merges `incoming` into one list by the rules above.
pub(crate) fn merge_all(incoming: Vec<Node>) -> Vec<Node> {
    let mut merged = Vec::new();
    merge_list(&mut merged, incoming);
    merged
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
