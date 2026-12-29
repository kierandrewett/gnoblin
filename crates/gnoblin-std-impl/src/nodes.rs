//! Reads and writes of the tree's nodes the library makes through the core SDK.
//!
//! A read of a node that is gone, or of a property the schema lacks, yields the empty value of its kind instead of a failure: the
//! library asks about windows and outputs that may close in the same batch, and a layout pass must not abort on one of them. A
//! write that fails is logged by the caller's guard; the next pass tries again.
//!
//! While the generation of `g` stages a transition, every read here sees what the transition staged first and every write is staged
//! (`animation::transaction`), whatever the kind of the property.

use gnoblin_core::host::{Host, NodeId, Rect, Timing, Value};
#[cfg(feature = "testing")]
use std::cell::Cell;

use crate::animation::staging::Prop;
use crate::animation::transaction::{stage_or_release, staged};
use crate::state::NodeId as Id;

#[cfg(feature = "testing")]
thread_local! {
    static ACCESSES: Cell<u64> = const { Cell::new(0) };
}

/// How many times this thread's library has asked the core for a node since it started. A test that says a turn reads no window
/// compares it before and after the turn (`gnoblin_std_impl::native_accesses`).
#[cfg(feature = "testing")]
pub(crate) fn accesses() -> u64 {
    ACCESSES.with(Cell::get)
}

/// Notes one trip to the core, for [`accesses`]; nothing without the testing feature.
#[inline]
fn counted() {
    #[cfg(feature = "testing")]
    ACCESSES.with(|count| count.set(count.get() + 1));
}

/// A handle on the node `id`.
fn node(g: &Host, id: Id) -> gnoblin_core::host::Node {
    counted();
    g.node(NodeId(id))
}

/// Whether the node is in the tree as this turn sees it.
pub(crate) fn alive(g: &Host, id: Id) -> bool {
    node(g, id).is_alive()
}

/// A number property, `0` when it cannot be read.
pub(crate) fn number(g: &Host, id: Id, key: &str) -> f64 {
    if let Some(Prop::Number(staged)) = staged(g, id, key) {
        return staged;
    }
    node(g, id).get_f64(key).unwrap_or(0.0)
}

/// A boolean property, `false` when it cannot be read.
pub(crate) fn flag(g: &Host, id: Id, key: &str) -> bool {
    flag_or(g, id, key, false)
}

/// A boolean property, `default` when it cannot be read.
pub(crate) fn flag_or(g: &Host, id: Id, key: &str, default: bool) -> bool {
    if let Some(Prop::Bool(staged)) = staged(g, id, key) {
        return staged;
    }
    node(g, id).get_bool(key).unwrap_or(default)
}

/// A text property, empty when it cannot be read.
pub(crate) fn text(g: &Host, id: Id, key: &str) -> String {
    if let Some(Prop::Text(staged)) = staged(g, id, key) {
        return staged;
    }
    node(g, id).get_text(key).unwrap_or_default()
}

/// A property that refers to another node: `None` for nil and for what cannot be read.
pub(crate) fn node_ref(g: &Host, id: Id, key: &str) -> Option<Id> {
    if let Some(Prop::Node(staged)) = staged(g, id, key) {
        return (staged != 0).then_some(staged);
    }
    node(g, id).get_node(key).ok().flatten().map(|other| other.id().0)
}

/// Whether the window is drawn: a window nothing has hidden is.
pub(crate) fn visible(g: &Host, id: Id) -> bool {
    flag_or(g, id, "visible", true)
}

/// The window's rectangle: what the plugin wrote, or what the client committed until it did.
pub(crate) fn rect_of(g: &Host, id: Id) -> Rect {
    Rect::new(
        number(g, id, "x"),
        number(g, id, "y"),
        number(g, id, "width"),
        number(g, id, "height"),
    )
}

/// Writes a list of texts when it differs from what the node holds.
pub(crate) fn write_texts(g: &Host, id: Id, key: &str, values: &[String]) {
    let held = match node(g, id).get(key) {
        Ok(Value::Texts(held)) => held,
        _ => Vec::new(),
    };
    if held != values {
        let _ = node(g, id).set(key, Value::Texts(values.to_vec()));
    }
}

/// A list of numbers (`size_hints`), empty when it cannot be read.
pub(crate) fn numbers(g: &Host, id: Id, key: &str) -> Vec<f64> {
    match node(g, id).get(key) {
        Ok(Value::List(list)) => list,
        _ => Vec::new(),
    }
}

/// A list of numbers (`rotation`, `scale`) as three components, `fallback` when it is not three numbers.
pub(crate) fn triple(g: &Host, id: Id, key: &str, fallback: [f64; 3]) -> [f64; 3] {
    if let Some(Prop::Triple(staged)) = staged(g, id, key) {
        return staged;
    }
    match node(g, id).get(key) {
        Ok(Value::List(list)) if list.len() == 3 => [list[0], list[1], list[2]],
        _ => fallback,
    }
}

/// The rectangle a plugin published as a node's `area` (x, y, width, height), `None` when the property is not four finite numbers with
/// a width and a height of at least a pixel, which is what it holds while nothing publishes one.
pub(crate) fn published_rect(g: &Host, id: Id, key: &str) -> Option<Rect> {
    match node(g, id).get(key) {
        Ok(Value::List(list)) if list.len() == 4 && list.iter().all(|number| number.is_finite()) => {
            (list[2] >= 1.0 && list[3] >= 1.0).then(|| Rect::new(list[0], list[1], list[2], list[3]))
        }
        _ => None,
    }
}

/// Writes a list of numbers when it differs from what the node holds.
pub(crate) fn write_list(g: &Host, id: Id, key: &str, values: &[f64]) {
    if !matches!(node(g, id).get(key), Ok(Value::List(held)) if held == values) {
        let _ = node(g, id).set(key, Value::List(values.to_vec()));
    }
}

/// A write of the library's own: held while a transition is staging, else made at once (and a transition that played the property lets
/// it go).
fn put(g: &Host, id: Id, key: &str, value: Prop) {
    if stage_or_release(g, id, key, &value) {
        return;
    }
    let _ = node(g, id).set(key, value.to_value());
}

/// Writes a number property when it differs from what the node holds.
pub(crate) fn write_num(g: &Host, id: Id, key: &str, value: f64) {
    if number(g, id, key) != value {
        put(g, id, key, Prop::Number(value));
    }
}

/// Writes the four rectangle properties whether or not they differ from what the window holds: a window the compositor has not given
/// a place reads as its committed size, and a placement that only repeats it would leave the place unset. The compositor may also hold
/// a size its client drew that the plugin has not heard of yet: a write of only the sides that differ from what the plugin heard would
/// leave the others at that size.
pub(crate) fn write_rect_all(g: &Host, id: Id, rect: &Rect) {
    for (key, value) in [
        ("x", rect.x),
        ("y", rect.y),
        ("width", rect.width),
        ("height", rect.height),
    ] {
        put(g, id, key, Prop::Number(value));
    }
}

/// Writes `value` as a timed write. The tree holds the value at once. The compositor draws the property from its drawn value to
/// `value` over `ms` milliseconds along `samples` (progress from 0 to 1, evenly spaced in time). A timed write of the same property
/// that still plays turns round from the drawn value, with no jump and no restart. With under a millisecond the value lands at once.
/// A transition a plugin stages does not capture this write.
pub(crate) fn write_timed(g: &Host, id: Id, key: &str, value: Prop, ms: f64, samples: &[f64]) {
    if ms.is_nan() || ms < 1.0 {
        let _ = node(g, id).set(key, value.to_value());
        return;
    }
    let timing = Timing {
        seconds: ms / 1000.0,
        delay: 0.0,
        tween: None,
        samples: samples.to_vec(),
    };
    let _ = node(g, id).set_timed(key, value.to_value(), &timing);
}

/// Writes the four rectangle properties of a window as timed writes: the window moves from the rectangle it is drawn at to `rect`
/// over `ms` milliseconds, and its client is asked for the size at once ([`write_timed`]).
pub(crate) fn write_rect_timed(g: &Host, id: Id, rect: &Rect, ms: f64, samples: &[f64]) {
    for (key, value) in [
        ("x", rect.x),
        ("y", rect.y),
        ("width", rect.width),
        ("height", rect.height),
    ] {
        write_timed(g, id, key, Prop::Number(value), ms, samples);
    }
}

/// Writes a boolean property when it differs from what the node holds.
pub(crate) fn write_flag(g: &Host, id: Id, key: &str, value: bool) {
    let held = match staged(g, id, key) {
        Some(Prop::Bool(staged)) => Some(staged),
        _ => node(g, id).get_bool(key).ok(),
    };
    if held != Some(value) {
        put(g, id, key, Prop::Bool(value));
    }
}

/// Writes a three-component property when it differs from what the node holds.
pub(crate) fn write_triple(g: &Host, id: Id, key: &str, value: [f64; 3], default: [f64; 3]) {
    if triple(g, id, key, default) != value {
        put(g, id, key, Prop::Triple(value));
    }
}

/// The first seat of the tree, or `None` for a tree with no seat (nothing then has the keyboard, and nothing is asked to).
pub(crate) fn seat(g: &Host) -> Option<gnoblin_core::host::Node> {
    counted();
    let seat = g.class("seat").ok()?;
    g.root()
        .ok()?
        .children()
        .ok()?
        .into_iter()
        .find(|child| child.class().ok() == Some(seat))
}

/// The window that has the keyboard, among `clients`: the one the seat's focus names, as a plugin gives focus by writing the seat's
/// `focus` and a compositor was seen not to keep a window's own `focused` current while the plugin host holds the tree. A tree with no seat
/// has no seat focus to read, so the window whose own `focused` is set is the answer.
pub(crate) fn focused_window(g: &Host, clients: &[Id]) -> Option<Id> {
    match seat(g) {
        Some(seat) => seat
            .get_node("focus")
            .ok()
            .flatten()
            .map(|focus| focus.id().0)
            .filter(|focus| clients.contains(focus)),
        None => clients.iter().copied().find(|client| flag(g, *client, "focused")),
    }
}

/// Writes the four rectangle properties that differ from the window's own.
pub(crate) fn write_rect(g: &Host, id: Id, rect: &Rect) {
    write_num(g, id, "x", rect.x);
    write_num(g, id, "y", rect.y);
    write_num(g, id, "width", rect.width);
    write_num(g, id, "height", rect.height);
}

/// The seat's pointer, as the seat reports it (`pointer_x` and `pointer_y`), or `None` for a tree with no seat.
pub(crate) fn pointer(g: &Host) -> Option<(f64, f64)> {
    let seat = seat(g)?;
    Some((seat.get_f64("pointer_x").ok()?, seat.get_f64("pointer_y").ok()?))
}
