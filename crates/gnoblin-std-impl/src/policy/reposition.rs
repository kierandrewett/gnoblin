//! `repositioning`: keyboard move and resize. The arrow keys move the window by `key_step` pixels (or grow and shrink it by that much
//! when resizing).
//!
//! Return, Enter or Space keeps the new place; Escape puts the window back where it was. The mode holds the keyboard (a plain tree node,
//! which draws nothing, has it) and gives it back to the window when it ends; the plugin that began it shows a hint. It also ends when the
//! window closes (the window goes back) or the session locks (the window keeps its place). Only floating windows on the shown workspace
//! can move this way: a maximised, fullscreen or tiled window is refused, and a snapped one is unsnapped first. Only one window can be
//! repositioned at a time.

use std::rc::Rc;

use gnoblin_core::host::{NodeId, Rect};
use gnoblin_object::server::{Builder, Cx};
use gnoblin_object::{ErrorCode, Fail, Obj, Res, Val};

use super::stack::{self, alive, rect_val};
use crate::bindings::steps::SizeHints;
use crate::nodes;
use crate::object::client::client_node;
use crate::object::record::{edit, enumeration, look, record};
use crate::plugin_state::Snap;
use crate::runtime::{Runtime, TreeSignal, core_fail, refused, runtime_of};

/// How far an arrow key moves or resizes the window, in pixels.
const KEY_STEP: f64 = 16.0;
/// The least width a resize keeps, in pixels.
const MIN_WIDTH: f64 = 120.0;
/// The least height a resize keeps, in pixels.
const MIN_HEIGHT: f64 = 80.0;

/// The values of the schema's `reposition_mode` enum, which count from 1: `move` is 1 and `resize` is 2.
pub(super) const MODE_MOVE: u32 = 1;
pub(super) const MODE_RESIZE: u32 = 2;

/// What a keyboard mode keeps of its window.
#[derive(Clone, Copy, Debug)]
struct GrabPart {
    client: u64,
    mode: u32,
    /// Where the window was when the mode began: `finish(false)` puts it back.
    from: Rect,
    /// The snap it had, which `finish(false)` gives back.
    snapped: Option<Snap>,
}

/// The mode that runs: what it keeps, the node that holds the keyboard, and its `reposition_grab` object.
#[derive(Clone, Copy, Debug)]
struct RepositionGrab {
    serial: u64,
    part: GrabPart,
    node: u64,
    obj: Obj,
}

/// What the keyboard mode keeps for one generation.
#[derive(Default)]
pub(crate) struct KeyMode {
    started: bool,
    /// The `repositioning` object.
    owner: Option<Obj>,
    /// The mode that runs.
    current: Option<RepositionGrab>,
    /// The serial of the last mode begun: a `reposition_grab` of a mode that ended still reads, and its `step` does nothing.
    serial: u64,
}

/// The state of a `reposition_grab`: what its mode kept, which stays readable after the mode ends.
struct GrabHandle {
    rt: Rc<Runtime>,
    serial: u64,
    part: GrabPart,
}

/// Whether the mode can be begun.
fn started(rt: &Runtime) -> bool {
    rt.policy.borrow().reposition.started
}

/// The mode that runs.
fn current(rt: &Runtime) -> Option<RepositionGrab> {
    rt.policy.borrow().reposition.current
}

/// Makes the node that holds the keyboard while the mode runs: 1x1 at the top of the tree, secure when the window is. The windows that
/// have no parent are given the root first, in the order they already have, because the tree stacks a parentless window after everything
/// under the root.
fn make_grab_node(rt: &Runtime, secure: bool) -> Res<u64> {
    let node = rt.g.create_node("node").map_err(core_fail)?;
    let id = node.id().0;
    let placed = (|| {
        node.set("width", 1.0)
            .map_err(|error| refused("reposition_grab", &error))?;
        node.set("height", 1.0)
            .map_err(|error| refused("reposition_grab", &error))?;
        if secure {
            node.set("secure", true)
                .map_err(|error| refused("reposition_grab", &error))?;
        }
        let root = rt.g.root().map_err(core_fail)?;
        for window in rt.g.windows().map_err(core_fail)? {
            let handle = rt.g.node(window.id());
            if handle.parent().ok().flatten().is_none() {
                handle
                    .insert_into(&root, None)
                    .map_err(|error| refused("reposition_grab", &error))?;
            }
        }
        node.insert_into(&root, None)
            .map_err(|error| refused("reposition_grab", &error))?;
        rt.set_focus(id)
    })();
    if let Err(fail) = placed {
        // A node the compositor already took is not an error.
        let _ = node.destroy();
        return Err(fail);
    }
    Ok(id)
}

/// Starts the mode for `client`. The mode that ran ends first, keeping where its window is. False for a window that is fullscreen,
/// maximised, tiled, gone or not showing, and before `start`.
pub(crate) fn begin(rt: &Rc<Runtime>, cx: &mut Cx<'_>, client: u64, mode: u32) -> Res<bool> {
    let owner = {
        let policy = rt.policy.borrow();
        if !policy.reposition.started {
            return Ok(false);
        }
        policy.reposition.owner
    };
    let Some(owner) = owner else {
        return Ok(false);
    };
    finish(rt, true);
    let floating = alive(rt, client)
        && !["fullscreen", "maximised", "tiled"]
            .iter()
            .any(|flag| nodes::flag(&rt.g, client, flag));
    // A modal dialog whose parent cannot be moved is not taken by a move: the parent holds it.
    let held = mode == MODE_MOVE && !look(rt.ctx, |st| Ok(st.attachments_hold(client)))?;
    if !floating || held || !stack::on_active_workspace(rt, client) {
        return Ok(false);
    }
    // The keys take the window from where it is drawn, part way through an unmaximise motion too.
    super::glide::stop(rt, client);
    let from = nodes::rect_of(&rt.g, client);
    // A pointer resize that ended holds no edge of a window the keys now resize from its top-left corner.
    edit(rt.ctx, |st| {
        if let Some(rec) = st.rec.get_mut(&client) {
            rec.anchor = None;
        }
        Ok(())
    })?;
    let snapped = look(rt.ctx, |st| Ok(st.snap_of(client)))?;
    if snapped.is_some() {
        edit(rt.ctx, |st| Ok(st.unsnap_client(client, false, false)))?;
    }
    // The grab only holds the keyboard; the plugin that began the mode shows what it is (Gnoblin draws no UI).
    let node = make_grab_node(rt, nodes::flag(&rt.g, client, "secure"))?;
    let part = GrabPart {
        client,
        mode,
        from,
        snapped,
    };
    let serial = {
        let mut policy = rt.policy.borrow_mut();
        policy.reposition.serial += 1;
        policy.reposition.serial
    };
    let handle = GrabHandle {
        rt: Rc::clone(rt),
        serial,
        part,
    };
    let obj = match cx
        .spawn("reposition_grab", handle)
        .and_then(|obj| cx.set_parent(obj, owner).map(|()| obj))
    {
        Ok(obj) => obj,
        Err(fail) => {
            let _ = rt.node(node).destroy();
            return Err(fail);
        }
    };
    rt.policy.borrow_mut().reposition.current = Some(RepositionGrab {
        serial,
        part,
        node,
        obj,
    });
    if mode == MODE_RESIZE {
        resizing(rt, client, &["right", "bottom"]);
    }
    rt.schedule();
    rt.announce(owner, |cx| {
        cx.changed("current");
        cx.changed("grab");
    });
    Ok(true)
}

/// Names the edges the keys move in the window's `resize_edges`: the keys keep its top-left corner and move the right and
/// bottom edges. Empty when the mode ends.
fn resizing(rt: &Runtime, client: u64, edges: &[&str]) {
    let edges: Vec<String> = edges.iter().map(|edge| (*edge).to_owned()).collect();
    nodes::write_texts(&rt.g, client, "resize_edges", &edges);
}

/// One arrow key of the running mode: the window moves, or grows or shrinks, by `dx` and `dy`. A move goes where the plugin that limits
/// moves (`window_state.move_limit`) lets it, and with none, where the keys say; nothing here keeps the window inside an area. A modal
/// dialog takes the window it is attached to along.
fn step(rt: &Runtime, grab: &GrabPart, dx: f64, dy: f64) {
    let at = nodes::rect_of(&rt.g, grab.client);
    if grab.mode == MODE_MOVE {
        let moved = Rect::new(at.x + dx, at.y + dy, at.width, at.height);
        let limited = super::limit_move_attached(rt.ctx, grab.client, "keyboard", moved);
        let _ = edit(rt.ctx, |st| {
            st.place_moved(grab.client, &limited);
            Ok(())
        });
    } else {
        // A client drawn in steps (a terminal's character cells) grows by the whole number of steps nearest a key's travel, at least
        // one, between the least and the most size it states.
        let hints = SizeHints::of(&nodes::numbers(&rt.g, grab.client, "size_hints"));
        let by = |travel: f64, step: f64| {
            if step > 1.0 && travel != 0.0 {
                travel.signum() * (travel.abs() / step).round().max(1.0) * step
            } else {
                travel
            }
        };
        let (width, height) = hints.snap(at.width + by(dx, hints.step.0), at.height + by(dy, hints.step.1));
        let (min_width, min_height) = hints.min_or((MIN_WIDTH, MIN_HEIGHT));
        let (max_width, max_height) = hints.max().unwrap_or((f64::INFINITY, f64::INFINITY));
        nodes::write_rect(
            &rt.g,
            grab.client,
            &Rect::new(
                at.x,
                at.y,
                width.min(max_width).max(min_width),
                height.min(max_height).max(min_height),
            ),
        );
    }
}

/// Ends the mode. With `keep` the window stays where it is and that is the rectangle it floats at; without, it goes back to where the mode
/// found it, snapped again if it was. False when no mode was running.
pub(crate) fn finish(rt: &Rc<Runtime>, keep: bool) -> bool {
    let Some(grab) = current(rt) else {
        return false;
    };
    let owner = {
        let mut policy = rt.policy.borrow_mut();
        policy.reposition.current = None;
        policy.reposition.owner
    };
    let client = grab.part.client;
    if alive(rt, client) {
        if grab.part.mode == MODE_RESIZE {
            resizing(rt, client, &[]);
        }
        if keep {
            let bounds = nodes::rect_of(&rt.g, client);
            let _ = edit(rt.ctx, |st| {
                if let Some(rec) = st.rec.get_mut(&client) {
                    rec.state.left_at(bounds);
                }
                Ok(())
            });
        } else {
            if grab.part.mode == MODE_MOVE {
                let _ = edit(rt.ctx, |st| {
                    st.place_moved(client, &grab.part.from);
                    Ok(())
                });
            } else {
                nodes::write_rect(&rt.g, client, &grab.part.from);
            }
            if let Some(snap) = grab.part.snapped {
                let _ = edit(rt.ctx, |st| {
                    if let Some(rec) = st.rec.get_mut(&client) {
                        rec.state.put_snap(snap);
                    }
                    Ok(())
                });
                // Snapped again, its client is told the zone's edges again.
                if let Some(area) = super::drags::work_area(rt.ctx, Some(client))
                    && let Some(zone) = crate::plugin_state::tile_rect(snap.zone, &area)
                {
                    nodes::write_texts(
                        &rt.g,
                        client,
                        "tiled_edges",
                        &crate::plugin_state::snap_edges(&zone, &area),
                    );
                }
            }
        }
    }
    // A node the compositor already took, or one of a generation that ended, is not an error.
    let _ = rt.g.node(NodeId(grab.node)).destroy();
    if alive(rt, client) {
        stack::focus(rt, Some(client));
    }
    if let Some(owner) = owner {
        rt.announce(owner, |cx| {
            cx.changed("current");
            cx.changed("grab");
            cx.emit("ended", vec![Val::Text(client.to_string()), Val::Bool(keep)]);
        });
    }
    true
}

/// The generation ended: the node that holds the keyboard goes. The window stays where it is.
pub(crate) fn end(rt: &Runtime) {
    if let Some(grab) = rt.policy.borrow_mut().reposition.current.take() {
        if grab.part.mode == MODE_RESIZE {
            resizing(rt, grab.part.client, &[]);
        }
        // A node the compositor already took, or one of a generation that ended, is not an error.
        let _ = rt.g.node(NodeId(grab.node)).destroy();
    }
}

/// A key for the grab's node: it takes every key, pressed or released, until the mode ends. Answers whether the node is the grab's.
pub(crate) fn on_key(rt: &Rc<Runtime>, raw: &TreeSignal) -> bool {
    let Some(grab) = current(rt).filter(|grab| grab.node == raw.node) else {
        return false;
    };
    if !raw.pressed {
        return true;
    }
    let arrow = match raw.key.as_str() {
        "Left" => Some((-1.0, 0.0)),
        "Right" => Some((1.0, 0.0)),
        "Up" => Some((0.0, -1.0)),
        "Down" => Some((0.0, 1.0)),
        _ => None,
    };
    if let Some((dx, dy)) = arrow {
        step(rt, &grab.part, dx * KEY_STEP, dy * KEY_STEP);
    } else if matches!(raw.key.as_str(), "Return" | "KP_Enter" | "space") {
        finish(rt, true);
    } else if raw.key == "Escape" {
        finish(rt, false);
    }
    true
}

/// The window going ends the mode (it goes back), and the session locking ends it (it stays). Runs once a turn of the runtime.
pub(crate) fn watch(rt: &Rc<Runtime>) {
    let Some(grab) = current(rt) else {
        return;
    };
    if !alive(rt, grab.part.client) {
        finish(rt, false);
    } else if rt.locked() {
        finish(rt, true);
    }
}

/// Whether the runtime has to run every frame for the mode: the window going is not an event of the tree it can wait for.
pub(crate) fn polls(rt: &Runtime) -> bool {
    rt.policy.borrow().reposition.current.is_some()
}

pub(super) fn register(builder: &mut Builder) {
    let _ = builder
        .class::<GrabHandle>("reposition_grab")
        .ctor(|_cx, _inits| {
            Err(Fail::refused(
                ErrorCode::Unsupported,
                "the library makes the grab when a keyboard mode begins",
            ))
        })
        .get("mode", |h, _| Ok(enumeration(h.part.mode)))
        .get("client", |h, _| Ok(Val::Text(h.part.client.to_string())))
        .get("from", |h, _| Ok(rect_val(&h.part.from)))
        .get("snapped", |h, _| {
            Ok(h.part.snapped.map_or(Val::None, |snap| {
                record(vec![enumeration(snap.zone), rect_val(&snap.floating)])
            }))
        })
        .method("step", |h, _, args| {
            let (dx, dy) = (args[0].double()?, args[1].double()?);
            if current(&h.rt).is_some_and(|grab| grab.serial == h.serial) {
                step(&h.rt, &h.part, dx, dy);
            }
            Ok(Val::None)
        });
    let _ = builder
        .class::<()>("repositioning")
        .ctor(|_cx, _inits| Ok(()))
        .get("started", |_, cx| Ok(Val::Bool(started(&*runtime_of(cx)?))))
        .get("current", |_, cx| {
            let rt = runtime_of(cx)?;
            Ok(current(&rt).map_or(Val::None, |grab| Val::Text(grab.part.client.to_string())))
        })
        .get("grab", |_, cx| {
            let rt = runtime_of(cx)?;
            match current(&rt) {
                Some(grab) => cx.handout(grab.obj),
                None => Ok(Val::None),
            }
        })
        .get("key_step", |_, _| Ok(Val::Double(KEY_STEP)))
        .get("min_width", |_, _| Ok(Val::Double(MIN_WIDTH)))
        .get("min_height", |_, _| Ok(Val::Double(MIN_HEIGHT)))
        .method("start", |_, cx, _| {
            let rt = runtime_of(cx)?;
            let mut policy = rt.policy.borrow_mut();
            if !policy.reposition.started {
                policy.reposition.started = true;
                policy.reposition.owner = Some(cx.me());
                drop(policy);
                rt.schedule();
            }
            Ok(Val::None)
        })
        .method("begin", |_, cx, args| {
            let rt = runtime_of(cx)?;
            let mode = args[1].enum_value()?;
            let client = client_node(cx.ctx(), "begin", &args[0])?;
            Ok(Val::Bool(begin(&rt, cx, client, mode)?))
        })
        .method("finish", |_, cx, args| {
            Ok(Val::Bool(finish(&runtime_of(cx)?, args[0].bool()?)))
        });
}
