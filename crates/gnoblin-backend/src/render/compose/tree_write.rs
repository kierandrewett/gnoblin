//! The composer's writes into the plugin's tree.
//!
//! Every node the composer makes, every value it reports and every node it removes goes through the methods here, and
//! each records the change it made from what the scene took. A value goes through
//! [`compositor_set`](gnoblin_render::transaction::compositor_set), which checks it against the class schema and skips a
//! value the node already holds; a refused write changes nothing, publishes nothing and is logged. So the plugin's
//! mirror, which is built from a snapshot of the scene and then from these changes, holds what the scene holds. The
//! property names are [`member`](super::member)'s.

use std::fmt;

use gnoblin_render::SceneError;
use gnoblin_render::transaction::{ClassInfo, PropertyInfo, compositor_set};

use super::*;

/// The schema the composer's writes are checked against: the tree namespace of the catalog the compositor serves.
#[derive(Clone)]
pub(super) struct TreeSchema(Arc<dyn ClassInfo + Send + Sync>);

impl TreeSchema {
    pub(super) fn new(classes: Arc<dyn ClassInfo + Send + Sync>) -> Self {
        Self(classes)
    }

    /// No schema: no class is declared, so each write is held to the scene alone.
    pub(super) fn none() -> Self {
        Self(Arc::new(NoSchema))
    }

    /// The classes of the schema.
    pub(super) fn classes(&self) -> &dyn ClassInfo {
        self.0.as_ref()
    }
}

impl fmt::Debug for TreeSchema {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("TreeSchema").finish_non_exhaustive()
    }
}

/// The schema of a composer nobody gave one: it declares no class.
struct NoSchema;

impl ClassInfo for NoSchema {
    fn has_class(&self, _class: &str) -> bool {
        false
    }

    fn property(&self, _class: &str, _key: &str) -> Option<PropertyInfo> {
        None
    }

    fn has_method(&self, _class: &str, _method: &str) -> bool {
        false
    }
}

impl Composer {
    /// Writes `value` as `key` of `node` and queues the change for the next batch, unless the node already holds it.
    /// A write the schema or the scene refuses changes nothing, queues nothing and is logged with the node, its class,
    /// the key and the refusal's code.
    pub(super) fn write(&mut self, node: NodeId, key: &str, value: TreeValue) {
        match compositor_set(&mut self.scene, self.schema.0.as_ref(), node, key, value) {
            Ok(change) => self.tree_changes.extend(change),
            Err(code) => log::warn!(
                area = "tree",
                node = node.get(),
                class = self.scene.class(node).unwrap_or(""),
                key,
                code = code.as_str(),
                "the compositor's write of a tree value is refused; the node keeps its value and nothing is published"
            ),
        }
    }

    /// Writes the `x`, `y`, `width` and `height` of `rect` from `from` on (2 leaves the place alone) that differ from
    /// `published`, the rectangle last written, and records each one written there.
    pub(super) fn write_rect(&mut self, node: NodeId, published: &mut [f64; 4], rect: [f64; 4], from: usize) {
        let keys = [
            member::node::X,
            member::node::Y,
            member::node::WIDTH,
            member::node::HEIGHT,
        ];
        for index in from..keys.len() {
            if published[index] == rect[index] {
                continue;
            }
            published[index] = rect[index];
            self.write(node, keys[index], TreeValue::Double(rect[index]));
        }
    }

    /// Inserts the node `id` of class `class` from `spec`, and queues its creation for the next batch: `created`, then
    /// `parented` when `spec` names a parent, as a plugin's `new` and `insert` would be told. Its values are written after,
    /// through [`Composer::write`].
    ///
    /// # Errors
    ///
    /// The scene's refusal, when it does not take the node; nothing is queued then.
    pub(super) fn create(&mut self, id: NodeId, spec: NodeSpec, class: &str) -> Result<(), SceneError> {
        let parent = spec.parent;
        self.scene.insert(id, spec)?;
        self.scene.set_class(id, Some(class.to_owned()))?;
        let index = self.scene.root_ids().iter().position(|root| *root == id).unwrap_or(0);
        self.tree_changes.push(TreeChange::Created {
            node: id,
            class: class.to_owned(),
            index,
        });
        if let Some(parent) = parent {
            let index = self
                .scene
                .children(parent)
                .and_then(|children| children.iter().position(|child| *child == id))
                .unwrap_or(0);
            self.tree_changes.push(TreeChange::Parented {
                node: id,
                parent,
                index,
            });
        }
        Ok(())
    }

    /// Removes a node and its subtree from the scene, queueing its destruction for the next batch.
    pub(super) fn drop_node(&mut self, node: NodeId) {
        if let Ok(removed) = self.scene.remove(node) {
            self.tree_changes.push(TreeChange::Destroyed { node, removed });
        }
    }
}
