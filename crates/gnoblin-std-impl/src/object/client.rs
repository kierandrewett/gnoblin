//! A client the plugin passes to a class of `gnoblin.std`: a handle of the core's `Client` (`object:gnoblin.model.client`).
//!
//! The object protocol hands such a value to this library as it is: the wire carries no namespace, so the value says only "an object
//! number and the class the sender thinks it is". The library does not trust it. It trusts the type the catalog declares for the
//! parameter, and asks the core, which issued the handle, what the handle is before it uses it.
//!
//! What a call with a client handle answers:
//!
//! | the handle is                                   | the call fails with                                                       |
//! | ----------------------------------------------- | ------------------------------------------------------------------------- |
//! | not an object (text, a number)                  | `E_TYPE`                                                                  |
//! | one the core released                           | `E_STALE`, as a call on any released handle                               |
//! | an object of another class of the core          | `E_TYPE`                                                                  |
//! | a client the compositor no longer manages       | `E_NO_SUCH_NODE`: `Client#<id>.<member>: the client is gone`, as the core |
//! |                                                 | answers a write or a call on that client                                  |
//! | a live client                                   | none: the call proceeds on the window's node                              |
//!
//! A destroyed client that the plugin still holds is not stale: the core keeps it as a frozen object so its last values stay readable.
//! It is gone all the same, so a window state or a menu cannot be made for it.

use std::collections::HashMap;

use gnoblin_core_abi::{self as abi, GnoblinCtx};
use gnoblin_object::{Fail, Obj, Res, Val};

use super::core_api;

/// The namespace the core serves its classes in.
const CORE: &str = "gnoblin.model";

/// How many turns look for a window's `Client` before the library stops: the core lists a window from its next batch.
const ARRIVAL_TRIES: u8 = 3;

/// Whether a generation keeps the `Client` of every window the library tracks, so that it can tell of one that closed.
///
/// The generation that opened the model always does. A plugin's generation over the host's model starts to when it first holds an
/// object that tells of windows (a workspace or a collection of clients): a window that closed before the plugin looked it up can no
/// longer be handed out, because the core lists only the windows that are open.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tracking {
    #[default]
    Off,
    /// The generation holds such an object, and the windows already open are taken at the next [`sync`]: the library's state was borrowed
    /// when it made the object.
    Pending,
    On,
}

/// The core's `Client` of each window the library tracks, for one generation: kept in its record (`generation/`).
#[derive(Default)]
pub(crate) struct HeldClients {
    /// Whether the generation keeps the `Client`s of all the windows (see [`Tracking`]).
    tracking: Tracking,
    /// Each window's `Client`, by node, held by one reference of the library's: a value that names it carries no reference, and each
    /// receiver takes its own from the core when the value is handed out (a queued signal holds its own until it is delivered).
    clients: HashMap<u64, Obj>,
    /// The node of each `Client` in `clients`, to read a client the plugin passes back without asking the core.
    nodes: HashMap<Obj, u64>,
    /// The core's collection of every client, which a window's `Client` is looked up in once, held by one reference.
    every: Option<Obj>,
    /// Windows that closed since the library's last turn ended: still held, so what the turn tells of them (the signals of their
    /// collections, the layout's `client_removed`) names the core's object, frozen with its last values.
    closing: Vec<u64>,
    /// Windows the library tracks and has not looked up yet, with the turns that looked for them. The turn's end looks each one up, so a
    /// window that closes later is told of as the core's object even when no plugin read it: once the window closed, the core no longer
    /// lists it, and a lookup then finds nothing.
    arriving: Vec<(u64, u8)>,
    /// Each output's `Output`, by node, held by one reference of the library's as `clients` holds a window's.
    outputs: HashMap<u64, Obj>,
    /// The core's collection of every output, which an output's `Output` is looked up in once, held by one reference.
    every_output: Option<Obj>,
}

impl HeldClients {
    /// Whether nothing is held.
    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn is_empty(&self) -> bool {
        self.clients.is_empty()
            && self.every.is_none()
            && self.closing.is_empty()
            && self.arriving.is_empty()
            && self.outputs.is_empty()
            && self.every_output.is_none()
    }
}

/// Reads what the library holds for `ctx`: `None` when the generation has no record.
fn read<R>(ctx: GnoblinCtx, work: impl FnOnce(&HeldClients) -> R) -> Option<R> {
    let generation = crate::generation::find(ctx)?;
    let held = generation.clients.borrow();
    Some(work(&held))
}

/// Changes what the library holds for `ctx`, making its record on the first touch: `None` when the generation is retiring or retired.
fn write<R>(ctx: GnoblinCtx, work: impl FnOnce(&mut HeldClients) -> R) -> Option<R> {
    let generation = crate::generation::of(ctx).ok()?;
    let mut held = generation.clients.borrow_mut();
    Some(work(&mut held))
}

/// Changes what the library holds for `ctx`, if its generation has a record.
fn change<R>(ctx: GnoblinCtx, work: impl FnOnce(&mut HeldClients) -> R) -> Option<R> {
    let generation = crate::generation::find(ctx)?;
    let mut held = generation.clients.borrow_mut();
    Some(work(&mut held))
}

/// The core's `Client` of the window `node`, as the value that hands it to a plugin (`VALUE_FOREIGN_OBJECT`): what every value of the library
/// that names a window is. The value holds no reference: a signal gives one to each listener, and an answer or the arguments of a method
/// the plugin implements must go through `Cx::hand_out` (or `Library::hand_out`) before they are handed over.
///
/// It never reads the library's state, so it may be called while the state is borrowed.
///
/// # Errors
///
/// The core has no client of that node, or its object protocol refused.
pub(crate) fn client_value(ctx: GnoblinCtx, node: u64) -> Res<Val> {
    let held = read(ctx, |held| held.clients.get(&node).copied()).flatten();
    let obj = match held {
        Some(obj) => obj,
        None => look_up(ctx, node)?,
    };
    Ok(Val::Foreign {
        namespace: CORE.to_owned(),
        obj,
    })
}

/// The core's `Output` of the output `node`, as the value that hands it to a plugin: what [`client_value`] is for a window. The value holds
/// no reference; an answer must go through `Cx::hand_out` before it is handed over.
///
/// # Errors
///
/// The core has no output of that node, or its object protocol refused.
pub(crate) fn output_value(ctx: GnoblinCtx, node: u64) -> Res<Val> {
    let held = read(ctx, |held| held.outputs.get(&node).copied()).flatten();
    let obj = match held {
        Some(obj) => obj,
        None => look_up_output(ctx, node)?,
    };
    Ok(Val::Foreign {
        namespace: CORE.to_owned(),
        obj,
    })
}

/// Asks the core for the `Output` of `node` and keeps it.
fn look_up_output(ctx: GnoblinCtx, node: u64) -> Res<Obj> {
    let core = core_api(ctx)?;
    let every = match read(ctx, |held| held.every_output).flatten() {
        Some(every) => every,
        None => {
            let root = core.create(core.class("gnoblin")?, &[])?;
            let outputs = core.member(core.class_of(root)?, abi::MEMBER_PROPERTY, "outputs");
            let every = outputs
                .and_then(|outputs| core.get(root, outputs))
                .and_then(|every| every.object());
            let _ = core.release(root);
            let every = every?;
            write(ctx, |held| held.every_output = Some(every));
            every
        }
    };
    let get = core.member(core.class_of(every)?, abi::MEMBER_METHOD, "get")?;
    let obj = match core.call(every, get, &[Val::Text(node.to_string())])? {
        Val::Object { obj, .. } => obj,
        _ => {
            return Err(Fail::new(abi::E_NO_SUCH_NODE, format!("the core has no output {node}")));
        }
    };
    // Outputs come and go while a generation runs: each lookup lets go of the outputs the core says are gone, so the library holds about the
    // outputs there are. A plugin that has one of them holds its own reference.
    let held: Vec<(u64, Obj)> = read(ctx, |held| {
        held.outputs.iter().map(|(node, obj)| (*node, *obj)).collect()
    })
    .unwrap_or_default();
    let alive = core.member(core.class("output")?, abi::MEMBER_PROPERTY, "alive")?;
    for (gone, old) in held {
        if !core.get(old, alive).and_then(|value| value.bool()).unwrap_or(false) {
            let _ = core.release(old);
            change(ctx, |held| held.outputs.remove(&gone));
        }
    }
    write(ctx, |held| held.outputs.insert(node, obj));
    Ok(obj)
}

/// Asks the core for the `Client` of `node` and keeps it.
fn look_up(ctx: GnoblinCtx, node: u64) -> Res<Obj> {
    let core = core_api(ctx)?;
    let every = match read(ctx, |held| held.every).flatten() {
        Some(every) => every,
        None => {
            let root = core.create(core.class("gnoblin")?, &[])?;
            let clients = core.member(core.class_of(root)?, abi::MEMBER_PROPERTY, "clients");
            let every = clients
                .and_then(|clients| core.get(root, clients))
                .and_then(|every| every.object());
            let _ = core.release(root);
            let every = every?;
            write(ctx, |held| held.every = Some(every));
            every
        }
    };
    let get = core.member(core.class_of(every)?, abi::MEMBER_METHOD, "get")?;
    let obj = match core.call(every, get, &[Val::Text(node.to_string())])? {
        Val::Object { obj, .. } => obj,
        _ => {
            return Err(Fail::new(abi::E_NO_SUCH_NODE, format!("the core has no client {node}")));
        }
    };
    write(ctx, |held| {
        held.clients.insert(node, obj);
        held.nodes.insert(obj, node);
    });
    Ok(obj)
}

/// The generation `ctx` holds an object that tells of windows: it keeps the `Client` of every window from now on. The windows that are
/// open are taken at once, so one that closes before the library's next turn is still told of; when the library's state is borrowed
/// they are taken by the next [`sync`].
pub(crate) fn track(ctx: GnoblinCtx) {
    let first = change(ctx, |held| {
        let first = held.tracking == Tracking::Off;
        if first {
            held.tracking = Tracking::Pending;
        }
        first
    });
    if first != Some(true) {
        return;
    }
    let windows = crate::generation::model_of(ctx)
        .ok()
        .flatten()
        .and_then(|std| std.st.try_borrow().ok().map(|st| st.clients.clone()));
    if let Some(windows) = windows {
        take_windows(ctx, &windows);
    }
}

/// The generation `ctx` starts to keep the `Client` of each of `windows`, the windows the library tracks: they are looked up now, while
/// the core still lists them.
fn take_windows(ctx: GnoblinCtx, windows: &[u64]) {
    change(ctx, |held| {
        held.tracking = Tracking::On;
        for node in windows {
            if !held.clients.contains_key(node) && !held.arriving.iter().any(|(one, _)| one == node) {
                held.arriving.push((*node, 0));
            }
        }
    });
    look_up_arrivals(ctx);
}

/// The generations over the model the generation `opener` opened that keep the `Client` of every window: the opener, and each plugin's
/// generation that holds an object telling of windows.
fn tracking(opener: GnoblinCtx) -> Vec<GnoblinCtx> {
    let mut found = vec![opener];
    if let Some(model) = crate::generation::find(opener).and_then(|generation| generation.model()) {
        for generation in crate::generation::sharing(&model) {
            if generation.ctx() != opener && generation.clients.borrow().tracking == Tracking::On {
                found.push(generation.ctx());
            }
        }
    }
    found
}

/// The windows the library tracks, for each plugin generation that began to keep their `Client`s while the library's state was borrowed
/// ([`track`]). Outside any borrow of the library's state.
pub(crate) fn sync(std: &crate::state::Std) {
    let pending: Vec<GnoblinCtx> = crate::generation::sharing(std)
        .into_iter()
        .filter(|generation| generation.clients.borrow().tracking == Tracking::Pending)
        .map(|generation| generation.ctx())
        .collect();
    if pending.is_empty() {
        return;
    }
    let windows = std.st.borrow().clients.clone();
    for ctx in pending {
        take_windows(ctx, &windows);
    }
}

/// The library started tracking the window `node`, as the model `opener` opened: each generation that keeps the windows' `Client`s
/// looks it up when the library's turn ends ([`turn_over`]).
///
/// It never reads the library's state, so it may be called while the state is borrowed.
pub(crate) fn window_arrived(opener: GnoblinCtx, node: u64) {
    for ctx in tracking(opener) {
        client_arrived(ctx, node);
    }
}

/// The library forgot the window `node` (it closed): each generation that keeps its `Client` lets it go when the library's turn ends.
pub(crate) fn window_closed(opener: GnoblinCtx, node: u64) {
    for ctx in tracking(opener) {
        forget_client(ctx, node);
    }
}

/// The library's turn ended: every generation that keeps the windows' `Client`s lets go of those of the windows that closed
/// ([`turn_ended`]).
pub(crate) fn turn_over(opener: GnoblinCtx) {
    for ctx in tracking(opener) {
        turn_ended(ctx);
    }
}

/// The library started tracking the window `node`: its `Client` is looked up when the library's turn ends ([`turn_ended`]).
///
/// It never reads the library's state, so it may be called while the state is borrowed.
pub(crate) fn client_arrived(ctx: GnoblinCtx, node: u64) {
    write(ctx, |held| {
        if !held.clients.contains_key(&node) && !held.arriving.iter().any(|(one, _)| *one == node) {
            held.arriving.push((node, 0));
        }
    });
}

/// The library forgot the window `node` (it closed): its `Client` is let go when the library's turn ends ([`turn_ended`]).
pub(crate) fn forget_client(ctx: GnoblinCtx, node: u64) {
    change(ctx, |held| {
        held.arriving.retain(|(one, _)| *one != node);
        if held.clients.contains_key(&node) && !held.closing.contains(&node) {
            held.closing.push(node);
        }
    });
}

/// The library's turn ended: everything it tells of a window that closed has been said or queued (a queued signal holds what it
/// names), so the `Client`s of closed windows are let go. The windows that arrived since the last turn are looked up and kept.
pub(crate) fn turn_ended(ctx: GnoblinCtx) {
    let due: Vec<Obj> = change(ctx, |held| {
        let closing = std::mem::take(&mut held.closing);
        closing
            .into_iter()
            .filter_map(|node| held.clients.remove(&node))
            .inspect(|obj| {
                held.nodes.remove(obj);
            })
            .collect()
    })
    .unwrap_or_default();
    look_up_arrivals(ctx);
    if due.is_empty() {
        return;
    }
    // Released outside the borrow: the core may end the object, which tells nothing of this library.
    if let Ok(core) = core_api(ctx) {
        for obj in due {
            let _ = core.release(obj);
        }
    }
}

/// Looks up and keeps the `Client` of each window that arrived and has none yet: at the end of a turn, and once the library has
/// taken stock of the windows already open (a library that opens runs no turn until something changes). A window the core does not
/// list yet is looked for again at the end of the next turns, a few times; a signal that names it later looks it up then anyway.
///
/// It never reads the library's state, so it may be called while the state is borrowed.
pub(crate) fn look_up_arrivals(ctx: GnoblinCtx) {
    let arriving = change(ctx, |held| std::mem::take(&mut held.arriving)).unwrap_or_default();
    // Looked up outside the borrow, as `client_value` does.
    let mut again = Vec::new();
    for (node, tries) in arriving {
        let known = read(ctx, |held| held.clients.contains_key(&node)).unwrap_or(false);
        if !known && look_up(ctx, node).is_err() && tries + 1 < ARRIVAL_TRIES {
            again.push((node, tries + 1));
        }
    }
    if !again.is_empty() {
        change(ctx, |held| held.arriving.extend(again));
    }
}

/// The node of a `Client` the library handed out and whose window is open, without asking the core: `None` for a handle it does not hold
/// or one whose window closed.
fn held_node(ctx: GnoblinCtx, obj: Obj) -> Option<u64> {
    read(ctx, |held| {
        let node = *held.nodes.get(&obj)?;
        (!held.closing.contains(&node)).then_some(node)
    })
    .flatten()
}

/// The node of the window the client `value` is, for a call of the member `member` (named in the message of a failure).
///
/// # Errors
///
/// The value is not a handle of the core's `Client`, the handle was released, or the client is gone: see the table of this module.
pub(crate) fn client_node(ctx: GnoblinCtx, member: &str, value: &Val) -> Res<u64> {
    let obj = match value {
        Val::Object { obj, .. } => obj,
        Val::Foreign { namespace, obj } if namespace == CORE => obj,
        _ => {
            return Err(Fail::type_error(format!(
                "`{member}` takes a Client, got {}",
                value.kind_name()
            )));
        }
    };
    // A `Client` this library handed out is a window it knows: the common case on a layout's path. Only whether it is alive is asked of
    // the core, which marks a window dead before it tells anyone it closed; the library hears of the close later, so its own record of
    // the window can still say open while a plugin's `closed` listener runs.
    if let Some(node) = held_node(ctx, *obj) {
        let core = core_api(ctx)?;
        let alive = core.member(core.class("client")?, abi::MEMBER_PROPERTY, "alive")?;
        if core.get(*obj, alive)?.bool()? {
            return Ok(node);
        }
        return Err(Fail::new(
            abi::E_NO_SUCH_NODE,
            format!("Client#{node}.{member}: the client is gone"),
        ));
    }
    let core = core_api(ctx)?;
    // The class the core says the handle is, not the one the sender named: a released handle fails here.
    let class = core.class_of(*obj)?;
    let client = core.class("client")?;
    if class != client {
        return Err(Fail::type_error(format!(
            "`{member}` takes a Client, got an object of another class"
        )));
    }
    let read = |name: &str| -> Res<Val> { core.get(*obj, core.member(client, abi::MEMBER_PROPERTY, name)?) };
    let id = read("id")?.text()?.to_owned();
    if !read("alive")?.bool()? {
        return Err(Fail::new(
            abi::E_NO_SUCH_NODE,
            format!("Client#{id}.{member}: the client is gone"),
        ));
    }
    let node = id
        .parse::<u64>()
        .map_err(|_| Fail::err(format!("the core named a client `{id}`, which is not a node number")))?;
    // The core lists a window before the library hears of it: a listener's `onAdded` may be the first to ask for it.
    crate::events::hear_of_client(ctx, node);
    Ok(node)
}

/// The node of the output the core `Output` `value` is, for a call of the member `member` (named in the message of a failure). The core
/// names an output by its node number in `id`.
///
/// # Errors
///
/// The value is not a handle of the core's `Output`, the handle was released, or the output is gone.
pub(crate) fn output_node(ctx: GnoblinCtx, member: &str, value: &Val) -> Res<u64> {
    let obj = match value {
        Val::Object { obj, .. } => obj,
        Val::Foreign { namespace, obj } if namespace == CORE => obj,
        _ => {
            return Err(Fail::type_error(format!(
                "`{member}` takes an Output, got {}",
                value.kind_name()
            )));
        }
    };
    let core = core_api(ctx)?;
    let output = core.class("output")?;
    if core.class_of(*obj)? != output {
        return Err(Fail::type_error(format!(
            "`{member}` takes an Output, got an object of another class"
        )));
    }
    let read = |name: &str| -> Res<Val> { core.get(*obj, core.member(output, abi::MEMBER_PROPERTY, name)?) };
    let id = read("id")?.text()?.to_owned();
    if !read("alive")?.bool()? {
        return Err(Fail::new(
            abi::E_NO_SUCH_NODE,
            format!("Output#{id}.{member}: the output is gone"),
        ));
    }
    id.parse::<u64>()
        .map_err(|_| Fail::err(format!("the core named an output `{id}`, which is not a node number")))
}

/// [`client_node`] for a client the call may leave out: none is `None`.
///
/// # Errors
///
/// As [`client_node`], for a client that is given.
pub(crate) fn optional_client_node(ctx: GnoblinCtx, member: &str, value: Option<&Val>) -> Res<Option<u64>> {
    match value {
        None | Some(Val::None) => Ok(None),
        Some(value) => client_node(ctx, member, value).map(Some),
    }
}
