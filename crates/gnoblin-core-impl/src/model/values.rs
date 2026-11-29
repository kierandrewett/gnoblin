//! What the model reads of the tree and how it turns it into values of the protocol.
//!
//! A window's or an output's properties are the tree's: this module reads one as the tick sees it (the shell's own pending writes
//! included, what a getter answers) or as the compositor last published it (what an event compares), and falls back to the schema's
//! default for a property nothing has written.

use gnoblin_object::server::Cx;
use gnoblin_object::{Fail, Res, Val};
use gnoblin_tree_client::session::TreeSession;

use crate::catalog;
use crate::session;
use crate::values::OwnedValue;

/// The catalog id of the tree class `name` (`window`, `screen`), zero when the catalog has none.
pub(super) fn tree_class(name: &str) -> u32 {
    catalog::tree_class_id(name)
}

/// The schema class of `node`, or none when it is not in the tree.
pub(super) fn class_name(node: u64) -> Option<String> {
    session::with(|session| session.tree_ref().ok().and_then(|tree| tree.class_of(node)))
}

/// Whether the generation is attached to the tree. A model that reads the tree attaches first, as every read of the SDK does, so a shell
/// that only uses the model never has to.
pub(super) fn attached(cx: &Cx<'_>) -> bool {
    session::with(|session| session.tree_ref().is_ok())
        || crate::tree::attach(cx.ctx(), gnoblin_core_abi::ATTACH_HOLDER) == gnoblin_core_abi::E_OK
}

/// The nodes of `class` the compositor has published, ordered by id.
pub(super) fn nodes_of(class: &str) -> Vec<u64> {
    session::with(|session| {
        let Ok(tree) = session.tree_ref() else {
            return Vec::new();
        };
        let mut nodes: Vec<u64> = tree
            .mirror()
            .ids()
            .filter(|id| tree.class_of(*id).as_deref() == Some(class))
            .collect();
        nodes.sort_unstable();
        nodes
    })
}

/// The windows the compositor has published, ordered by id except that a window comes after the windows it is a child of: the order a
/// walk of the tree visits them in.
pub(super) fn windows_parents_first() -> Vec<u64> {
    fn visit(tree: &TreeSession, id: u64, seen: &mut std::collections::HashSet<u64>, out: &mut Vec<u64>) {
        if !seen.insert(id) {
            return;
        }
        if let Some(parent) = tree.mirror().node(id).map(|record| record.parent)
            && tree.class_of(parent).as_deref() == Some("window")
        {
            visit(tree, parent, seen, out);
        }
        out.push(id);
    }
    let windows = nodes_of("window");
    session::with(|session| {
        let Ok(tree) = session.tree_ref() else {
            return windows;
        };
        let mut seen = std::collections::HashSet::new();
        let mut ordered = Vec::with_capacity(windows.len());
        for id in windows {
            visit(tree, id, &mut seen, &mut ordered);
        }
        ordered
    })
}

/// The windows back to front as this tick's tree stacks them: those under the root in tree order, then the ones the compositor made
/// without a parent, by node number (the order they were mapped in). The compositor leaves a window it maps unparented and owns where it
/// goes until a shell parents it, so a window nobody has raised is still a window of the stack, above every window under the root.
pub(super) fn stacked_windows(tree: &TreeSession) -> Vec<u64> {
    let is_window = |node: u64| tree.class_of(node).as_deref() == Some("window");
    let mut order: Vec<u64> = tree
        .children_of(tree.root())
        .unwrap_or_default()
        .iter()
        .copied()
        .filter(|node| is_window(*node))
        .collect();
    let mut orphans: Vec<u64> = tree
        .mirror()
        .ids()
        .filter(|node| is_window(*node) && tree.parent_of(*node).is_none_or(|parent| parent == 0))
        .collect();
    orphans.sort_unstable();
    order.extend(orphans);
    order
}

/// Gives every window the compositor made without a parent, but `skip`, the root as its parent in the order the tree stacks them, so what
/// is put under or over them afterwards lands where it was asked to.
pub(super) fn adopt_windows(tree: &mut TreeSession, skip: u64) -> Result<(), gnoblin_tree_client::session::WriteError> {
    let root = tree.root();
    for node in stacked_windows(tree) {
        if node != skip && tree.parent_of(node).is_none_or(|parent| parent == 0) {
            tree.insert(node, root, -1)?;
        }
    }
    Ok(())
}

/// What a property reads as before anything wrote it.
fn default_of(class: u32, key: &str) -> OwnedValue {
    catalog::property_id(class, key)
        .and_then(|id| catalog::property_def(class, id))
        .and_then(|def| OwnedValue::default_of(def.value_kind, def.default))
        .unwrap_or(OwnedValue::Double(0.0))
}

/// `key` of `node` as this tick sees it.
pub(super) fn live(node: u64, class: u32, key: &str) -> OwnedValue {
    session::with(|session| {
        session
            .tree_ref()
            .ok()
            .and_then(|tree| tree.get(node, key).and_then(OwnedValue::from_mirror))
    })
    .unwrap_or_else(|| default_of(class, key))
}

/// `key` of `node` as the compositor last published it.
pub(super) fn published(node: u64, class: u32, key: &str) -> OwnedValue {
    session::with(|session| {
        session
            .tree_ref()
            .ok()
            .and_then(|tree| tree.mirror().value(node, key).and_then(OwnedValue::from_mirror))
    })
    .unwrap_or_else(|| default_of(class, key))
}

impl OwnedValue {
    /// A number, whatever kind of number the tree holds.
    pub(super) fn number(&self) -> f64 {
        match self {
            OwnedValue::Double(value) => *value,
            OwnedValue::Int(value) => *value as f64,
            OwnedValue::Uint(value) | OwnedValue::Node(value) => *value as f64,
            _ => 0.0,
        }
    }

    /// Text, or empty for a value that is not text.
    pub(super) fn string(&self) -> String {
        match self {
            OwnedValue::Text(value) => value.clone(),
            _ => String::new(),
        }
    }

    /// A flag.
    pub(super) fn flag(&self) -> bool {
        matches!(self, OwnedValue::Bool(true))
    }

    /// The node a value names, zero for none.
    pub(super) fn node(&self) -> u64 {
        match self {
            OwnedValue::Node(value) | OwnedValue::Uint(value) => *value,
            _ => 0,
        }
    }

    /// The numbers of a list.
    pub(super) fn numbers(&self) -> Vec<f64> {
        match self {
            OwnedValue::List(values) => values.clone(),
            _ => Vec::new(),
        }
    }
}

/// A record of `class` (a class of this catalog) from fields given by name: the catalog says where each one goes.
pub(super) fn record(cx: &Cx<'_>, class: &str, named: Vec<(&str, Val)>) -> Res<Val> {
    let names = cx.record_fields(class)?;
    let mut fields = vec![Val::None; names.len()];
    for (name, value) in named {
        let at = names
            .iter()
            .position(|held| *held == name)
            .ok_or_else(|| Fail::no_such(format!("the record `{class}` has no field `{name}`")))?;
        fields[at] = value;
    }
    Ok(Val::Record {
        class: cx.class_named(class)?,
        fields,
    })
}

/// The fields of a record value by name, in the order of the catalog.
pub(super) fn fields_of<'a>(cx: &Cx<'_>, class: &str, value: &'a Val) -> Res<Vec<(&'static str, &'a Val)>> {
    let names = cx.record_fields(class)?;
    let fields = value.record()?;
    Ok(names.into_iter().zip(fields.iter()).collect())
}

/// A `rect`.
pub(super) fn rect(cx: &Cx<'_>, x: f64, y: f64, width: f64, height: f64) -> Res<Val> {
    record(
        cx,
        "rect",
        vec![
            ("x", Val::Double(x)),
            ("y", Val::Double(y)),
            ("width", Val::Double(width)),
            ("height", Val::Double(height)),
        ],
    )
}

/// A `size`.
pub(super) fn size(cx: &Cx<'_>, width: f64, height: f64) -> Res<Val> {
    record(
        cx,
        "size",
        vec![("width", Val::Double(width)), ("height", Val::Double(height))],
    )
}

/// A number the shell gave that must be finite.
pub(super) fn finite(value: &Val, target: &str) -> Res<f64> {
    let number = value.double()?;
    if number.is_finite() {
        Ok(number)
    } else {
        Err(Fail::type_error(format!("{target}: must be a finite number")))
    }
}

/// The names of the enum `name`'s values in the order the catalog declares them, for a conversion of a value to text.
pub(super) fn enum_name(cx: &Cx<'_>, value: &Val) -> Res<String> {
    let Val::Enum { class, value } = value else {
        return Err(Fail::type_error("an enum value was expected"));
    };
    let def = cx
        .class_def_of(*class)
        .ok_or_else(|| Fail::type_error("the enum is not in the catalog"))?;
    def.member(*value)
        .map(|member| member.name.to_owned())
        .ok_or_else(|| Fail::type_error("the enum has no such value"))
}
