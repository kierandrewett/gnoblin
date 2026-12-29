//! `window_state`: the answers to the requests windows make of the plugin, and the drags that `move` and `resize` start.
//!
//! The compositor waits for the plugin to answer each request of a window (`maximize`, `unmaximize`, `fullscreen`, `unfullscreen`, `minimize`,
//! `unminimize`, `close`, `raise`, `lower`, `activate`, `move`, `resize` and `menu`). A listener (`request_listener`) hears each one first, a
//! window's own listeners before the listeners of every window, in the order they were added; the first that calls `handle` answers it. If none
//! does, the stock policy runs, so two answers never meet. A listener that throws is reported and skipped. `menu` has no stock answer: the
//! plugin that draws the window menu answers it.
//!
//! - `maximize` fills the work area (the area the bars leave) and keeps the floating rectangle. A snapped window is unsnapped first. Refused
//!   when the window is maximised or fullscreen already. `unmaximize` gives the floating rectangle back. With `maximise_motion` on, both
//!   play a short motion of the window's rectangle (`glide.rs`); taking a maximised window away with the pointer does not.
//! - `fullscreen` covers the whole output, keeps the windowed rectangle and puts the window last among its siblings. Refused when it is
//!   fullscreen already.
//! - `minimize` hides the window and, if it held the keyboard, gives it to the topmost sibling that shows, or to nobody. `unminimize` shows it and
//!   gives it the keyboard only when nothing else has it.
//! - `activate` presents a window of the shown workspace: it comes back if minimised, and is focused and raised. A window of another workspace is
//!   left alone.
//! - `move` and `resize` start the pointer drags of the move and resize bindings. A tiled or fullscreen window is not dragged, a
//!   maximised one is not resized, and it is moved only by a `move` that a held press backs. A resize takes the side or the corner the
//!   window named (`client_request.edge`), or the one the press is nearest when it named none.
//! - A drag on a frame's titlebar is the same move drag, so a drop at a screen edge tiles the window when the seat's `edge_tiling` is on.
//! - A maximised or snapped window that a titlebar or a press-backed `move` takes goes back to the size it floated at first, under the
//!   pointer: a client that draws its own title bar asks for the `move`, naming the press, when it is dragged by it. A window a tiling
//!   layout places is not dragged.
//!
//! The floating and windowed rectangles a window goes back to are kept in the library's record of the window (`plugin_state.rs` `Rests`),
//! which every plugin shares: a window one plugin maximised is restored to its size by another (the move binding, a titlebar, a menu).

use std::rc::Rc;

use gnoblin_core::host::{Rect, Subscription};
use gnoblin_core_abi::GnoblinCtx;
use gnoblin_object::server::{Builder, PluginImpl};
use gnoblin_object::{Closure, ErrorCode, Fail, Obj, Res, Val};
use gnoblin_std_abi::{STD_SIDE_BOTTOM, STD_SIDE_LEFT, STD_SIDE_RIGHT, STD_SIDE_TOP};

use super::drags::work_area;
use super::glide;
use super::stack::{self, alive, rect_in, rect_val};
use super::tuck;
use crate::bindings::steps::{DragRule, GripChoice, Sides};
use crate::bindings::{DragCtx, DragHandler, RuleDrag};
use crate::builtin::Pt;
use crate::floating::{grow, shrink};
use crate::nodes;
use crate::object::client::{client_node, optional_client_node};
use crate::object::record::{edit, enumeration, look, record};
use crate::object::with_lib;
use crate::plugin_state::Rests;
use crate::runtime::{Runtime, runtime_of};
use crate::state::lookup_quiet;

/// How near two sides of a window a resize request's pointer must be for the corner between them to move, in pixels.
const RESIZE_CORNER_ZONE: f64 = 16.0;

/// A drag a request started ends after this long even when no button edge arrives, so it cannot follow the pointer indefinitely.
const REQUEST_DRAG_LIMIT_MS: f64 = 30_000.0;

/// How near a screen edge the pointer drops a window a move drag holds for it to tile, in pixels: the move binding's default.
const SNAP_MARGIN: f64 = 4.0;

/// Every request the compositor makes of a window, in the order of `client_request_kind`.
const KINDS: [&str; 16] = [
    "maximize",
    "unmaximize",
    "fullscreen",
    "unfullscreen",
    "minimize",
    "unminimize",
    "close",
    "raise",
    "lower",
    "activate",
    "move",
    "resize",
    "menu",
    "titlebar_double_click",
    "titlebar_middle_click",
    "titlebar_right_click",
];

const MAXIMIZE: u32 = 1;
const UNMAXIMIZE: u32 = 2;
const FULLSCREEN: u32 = 3;
const UNFULLSCREEN: u32 = 4;
const MINIMIZE: u32 = 5;
const UNMINIMIZE: u32 = 6;
const CLOSE: u32 = 7;
const RAISE: u32 = 8;
const LOWER: u32 = 9;
const ACTIVATE: u32 = 10;
const MOVE: u32 = 11;
const RESIZE: u32 = 12;
const TITLEBAR_DOUBLE_CLICK: u32 = 14;
const TITLEBAR_MIDDLE_CLICK: u32 = 15;
const TITLEBAR_RIGHT_CLICK: u32 = 16;

/// Every side or corner a window names for a resize, in the order of `resize_edge`, with the sides it moves.
const EDGES: [(&str, u32); 8] = [
    ("top", STD_SIDE_TOP),
    ("bottom", STD_SIDE_BOTTOM),
    ("left", STD_SIDE_LEFT),
    ("right", STD_SIDE_RIGHT),
    ("top_left", STD_SIDE_TOP | STD_SIDE_LEFT),
    ("top_right", STD_SIDE_TOP | STD_SIDE_RIGHT),
    ("bottom_left", STD_SIDE_BOTTOM | STD_SIDE_LEFT),
    ("bottom_right", STD_SIDE_BOTTOM | STD_SIDE_RIGHT),
];

/// The place of an edge's name in `resize_edge`, counted from 1: none for an empty name, or one the enum does not have.
fn edge_of(name: &str) -> Option<u32> {
    EDGES
        .iter()
        .position(|(known, _)| *known == name)
        .and_then(|at| u32::try_from(at + 1).ok())
}

/// The sides the `resize_edge` value `edge` moves.
fn sides_of(edge: u32) -> Option<Sides> {
    let at = usize::try_from(edge.checked_sub(1)?).ok()?;
    EDGES.get(at).map(|(_, flags)| Sides::from_flags(*flags))
}

/// Where the stock drag of a `move` or `resize` request starts: the press that holds the pointer, in the root's coordinates, and
/// the `resize_edge` the window named for a resize.
#[derive(Clone, Copy, Default)]
struct DragFrom {
    pressed: Option<Pt>,
    edge: Option<u32>,
}

/// The place of a request's name in `client_request_kind`, counted from 1.
fn kind_of(name: &str) -> Option<u32> {
    KINDS
        .iter()
        .position(|known| *known == name)
        .and_then(|at| u32::try_from(at + 1).ok())
}

/// A listener a plugin added.
#[derive(Clone)]
struct HeldListener {
    obj: Obj,
    plugin: Rc<PluginImpl>,
}

/// A drag a request started.
struct RequestDrag {
    client: u64,
    rule: RuleDrag,
    origin: Pt,
    started: f64,
    last: Pt,
    /// The titlebar's drag: it ends at the frame's release, not at a time limit.
    by_frame: bool,
}

/// What the answers to window requests keep for one generation.
#[derive(Default)]
pub(crate) struct WindowRequests {
    started: bool,
    /// The `window_state` object, which owns what a request makes.
    owner: Option<Obj>,
    now: Option<Closure>,
    /// `window_state.move_limit`: the plugin's answer to where a move may put a window.
    move_limit: Option<Closure>,
    /// The listeners of every window, in the order they were added.
    all: Vec<HeldListener>,
    /// The listeners of one window.
    own: Vec<(u64, HeldListener)>,
    drag: Option<RequestDrag>,
    /// The seat's pointer subscriptions, which wake the runtime for a drag a request started.
    listening: Vec<Subscription>,
    /// The window whose request the listeners hear now, with where the press that holds the pointer went down and the edge a resize
    /// named: a listener's `answer` starts the stock drag from there.
    asking: Option<(u64, DragFrom)>,
}

/// What a `window_state` object is to the moves of windows: it is told of them while it lives.
struct Told {
    ctx: GnoblinCtx,
    key: u64,
}

impl Drop for Told {
    fn drop(&mut self) {
        let _ = crate::generation::release(self.ctx, crate::generation::Kind::WindowState, self.key);
    }
}

/// The state of a `client_request`.
struct ClientAsk {
    kind: u32,
    client: u64,
    x: f64,
    y: f64,
    /// The `resize_edge` a `resize` request named.
    edge: Option<u32>,
    handled: bool,
}

/// The clock the drag's limit runs by, in milliseconds: the plugin's, or the core's (see `Runtime::core_now`).
fn clock(rt: &Runtime) -> f64 {
    let source = rt.policy.borrow().requests.now.clone();
    rt.clock_ms(source.as_ref(), "the clock of the window requests")
}

/// Whether the answers run.
pub(crate) fn started(rt: &Runtime) -> bool {
    rt.policy.borrow().requests.started
}

/// The plugin's answer to where a move may put a window (`window_state.move_limit`) in this generation, when it set one. Read without
/// waiting on the policy's borrow: the generation whose code runs now may hold it, and its own answer is not asked for then.
pub(super) fn move_limit(rt: &Runtime) -> Option<Closure> {
    rt.policy.try_borrow().ok()?.requests.move_limit.clone()
}

/// The id of `request_listener.on_request`.
fn listener_member() -> Option<u32> {
    with_lib(|lib| {
        let class = lib.class_id("request_listener")?;
        lib.member_id(class, gnoblin_core_abi::MEMBER_METHOD, "on_request")
    })
    .ok()
}

// ---- the compositor's requests --------------------------------------------------------------------------------------------------------

/// A request a window made. Answers whether a listener handled it (the stock answer ran when none did). A `move` or `resize` the client's
/// press holds the pointer for names that press's `button` (else 0) and where it went down, `x` and `y` in the root's coordinates: the
/// stock drag starts from there. A `resize` names the side or corner the window asked to resize from in `edge` (empty for none).
pub(crate) fn on_request(
    rt: &Rc<Runtime>,
    node: u64,
    request: &str,
    (x, y): (f64, f64),
    button: u64,
    edge: &str,
) -> bool {
    let owner = {
        let policy = rt.policy.borrow();
        if !policy.requests.started {
            return false;
        }
        policy.requests.owner
    };
    let (Some(kind), Some(owner)) = (kind_of(request), owner) else {
        return false;
    };
    if !alive(rt, node) {
        return false;
    }
    let listeners: Vec<HeldListener> = {
        let policy = rt.policy.borrow();
        policy
            .requests
            .own
            .iter()
            .filter(|(client, _)| *client == node)
            .map(|(_, listener)| listener.clone())
            .chain(policy.requests.all.iter().cloned())
            .collect()
    };
    // The press goes to the stock drag; a listener reads `x` and `y` only for a `menu` anchor, 0 for every other kind (the schema's
    // `client_request`).
    let pressed = (button != 0).then_some(Pt { x, y });
    let (x, y) = if pressed.is_some() { (0.0, 0.0) } else { (x, y) };
    let from = DragFrom {
        pressed,
        edge: edge_of(edge),
    };
    rt.policy.borrow_mut().requests.asking = Some((node, from));
    let handled = rt
        .with_cx(owner, |cx| -> Res<bool> {
            let made = cx.spawn(
                "client_request",
                ClientAsk {
                    kind,
                    client: node,
                    x,
                    y,
                    edge: from.edge,
                    handled: false,
                },
            )?;
            // The library keeps a reference to read what the listeners answered; each listener is handed one of its own.
            cx.hold(made)?;
            let member = listener_member();
            let mut handled = false;
            for listener in listeners {
                let Some(member) = member.filter(|member| listener.plugin.has(*member)) else {
                    continue;
                };
                let value = cx.handout(made)?;
                if let Err(fail) = listener.plugin.call(member, std::slice::from_ref(&value)) {
                    rt.warn(&format!("a request listener threw: {fail}"));
                }
                if cx
                    .with_state(made, |held: &mut ClientAsk| held.handled)
                    .unwrap_or(false)
                {
                    handled = true;
                    break;
                }
            }
            cx.unhold(made);
            Ok(handled)
        })
        .and_then(Result::ok)
        .unwrap_or(false);
    rt.policy.borrow_mut().requests.asking = None;
    if !handled {
        answer(rt, node, kind, from);
    }
    handled
}

/// Answers `kind` for `client` as the stock policy does. A move or resize starts from `from.pressed`, the press that holds the pointer,
/// when the request named one: the client asked once the pointer had left its drag threshold, and the window takes the pointer's whole
/// way. A resize takes the side or corner `from.edge` names, when the request named one. A click on the window's own titlebar does what
/// `window_state` says for it.
fn answer(rt: &Rc<Runtime>, client: u64, kind: u32, from: DragFrom) {
    match kind {
        MAXIMIZE => drop(maximise(rt, client)),
        UNMAXIMIZE => drop(unmaximise(rt, client)),
        FULLSCREEN => drop(enter_fullscreen(rt, client)),
        UNFULLSCREEN => drop(leave_fullscreen(rt, client)),
        MINIMIZE => drop(minimise(rt, client)),
        UNMINIMIZE => drop(unminimise(rt, client)),
        CLOSE => drop(rt.node(client).call("close", &[])),
        RAISE => stack::raise(rt, client),
        LOWER => stack::lower(rt, client),
        ACTIVATE => drop(present(rt, client)),
        MOVE => drop(begin_move(rt, client, from.pressed)),
        RESIZE => drop(begin_resize(rt, client, from.pressed, from.edge.and_then(sides_of))),
        TITLEBAR_DOUBLE_CLICK | TITLEBAR_MIDDLE_CLICK | TITLEBAR_RIGHT_CLICK => titlebar_click(rt, client, kind),
        _ => {}
    }
}

/// A click on a window's own titlebar: the request its action names (`window_state.titlebar_double_click` and the others), which the
/// listeners hear as any request. `menu` asks the compositor for the window's menu at the pointer (`show_menu`, as a titlebar a plugin
/// draws does), so it comes to every plugin as the `menu` request a client's `show_window_menu` makes. The two half maximises have no
/// request yet and do nothing, as `none`.
fn titlebar_click(rt: &Rc<Runtime>, client: u64, kind: u32) {
    let settings = super::wm_settings(rt.ctx);
    let action = match kind {
        TITLEBAR_DOUBLE_CLICK => settings.double_click,
        TITLEBAR_MIDDLE_CLICK => settings.middle_click,
        _ => settings.right_click,
    };
    let request = match action {
        super::TITLEBAR_TOGGLE_MAXIMIZE if nodes::flag(&rt.g, client, "maximised") => "unmaximize",
        super::TITLEBAR_TOGGLE_MAXIMIZE => "maximize",
        super::TITLEBAR_MINIMIZE => "minimize",
        super::TITLEBAR_LOWER => "lower",
        super::TITLEBAR_MENU => {
            drop(rt.node(client).call("show_menu", &[]));
            return;
        }
        _ => return,
    };
    let (x, y) = nodes::pointer(&rt.g).unwrap_or((0.0, 0.0));
    on_request(rt, client, request, (x, y), 0, "");
}

/// A `titlebar_action` value a plugin wrote.
fn titlebar_action(value: &Val) -> Res<u32> {
    let action = value.enum_value()?;
    let known = [
        super::TITLEBAR_TOGGLE_MAXIMIZE,
        super::TITLEBAR_TOGGLE_MAXIMIZE_HORIZONTALLY,
        super::TITLEBAR_TOGGLE_MAXIMIZE_VERTICALLY,
        super::TITLEBAR_MINIMIZE,
        super::TITLEBAR_LOWER,
        super::TITLEBAR_MENU,
        super::TITLEBAR_NONE,
    ];
    if known.contains(&action) {
        Ok(action)
    } else {
        Err(Fail::type_error(format!("{action} is not a titlebar_action")))
    }
}

// ---- the answers ----------------------------------------------------------------------------------------------------------------------

/// The rectangles `client` goes back to, from the library's record of the window that every plugin shares.
fn rests_of(rt: &Runtime, client: u64) -> Rests {
    look(rt.ctx, |st| Ok(st.rec.get(&client).map(|rec| rec.state.rests())))
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Changes the rectangles `client` goes back to, in the library's record of the window.
fn remember(rt: &Runtime, client: u64, change: impl FnOnce(&mut Rests)) {
    let _ = edit(rt.ctx, |st| {
        if let Some(rec) = st.rec.get_mut(&client) {
            change(rec.state.rests_mut());
        }
        Ok(())
    });
}

/// Takes a rectangle `client` goes back to out of the library's record of the window.
fn forget(rt: &Runtime, client: u64, take: impl FnOnce(&mut Rests) -> Option<Rect>) -> Option<Rect> {
    edit(rt.ctx, |st| {
        Ok(st.rec.get_mut(&client).and_then(|rec| take(rec.state.rests_mut())))
    })
    .ok()
    .flatten()
}

/// Fills the work area and keeps the floating rectangle in the library's shared record. Refused (false) when the window is maximised or
/// fullscreen already. With `window_state.maximise_motion` on, the window grows to the work area over a short motion (`glide.rs`); a
/// window that was going back to its floating rectangle turns round from where it is, and keeps that rectangle to go back to.
pub(crate) fn maximise(rt: &Rc<Runtime>, client: u64) -> bool {
    if nodes::flag(&rt.g, client, "maximised") || nodes::flag(&rt.g, client, "fullscreen") {
        return false;
    }
    let floating_end = glide::floating_end(rt, client);
    let done = edit(rt.ctx, |st| {
        // A snapped window grows from the rectangle it shows, and goes back to the one it floated at before the snap.
        let snapped = st.snap_of(client).map(|snap| snap.floating);
        if snapped.is_some() {
            st.unsnap_client(client, true, false);
        }
        let before = floating_end
            .or(snapped)
            .unwrap_or_else(|| nodes::rect_of(&st.g, client));
        let inset = st.inset_of(client);
        if let Some(rec) = st.rec.get_mut(&client) {
            rec.state.left_at(before);
            rec.state.rests_mut().floating = Some(before);
        }
        nodes::write_flag(&st.g, client, "maximised", true);
        Ok((before, st.work_area_of_client(client).map(|area| shrink(&area, &inset))))
    });
    match done {
        Ok((before, filled)) => {
            match filled {
                Some(filled) if !glide::begin(rt, client, true, before, filled) => {
                    nodes::write_rect_all(&rt.g, client, &filled);
                }
                Some(_) => {}
                None => glide::stop(rt, client),
            }
            true
        }
        Err(fail) => {
            rt.warn(&format!("the window could not be maximised: {fail}"));
            false
        }
    }
}

/// Leaves maximised and returns the floating rectangle, made smaller when it would cover most of the work area ([`restored`]). Refused (false)
/// when the window is not maximised. With
/// `window_state.maximise_motion` on, the window shrinks back over a short motion (`glide.rs`), turning round from where it is when it
/// was still growing.
pub(crate) fn unmaximise(rt: &Rc<Runtime>, client: u64) -> bool {
    leave_maximised(rt, client, true)
}

/// [`unmaximise`], over the motion when `moves` and the setting is on, else at once: a window the pointer takes away (the move binding,
/// a titlebar drag) goes back to its size at once, under the pointer.
fn leave_maximised(rt: &Rc<Runtime>, client: u64, moves: bool) -> bool {
    if !nodes::flag(&rt.g, client, "maximised") {
        return false;
    }
    let filled = glide::maximised_end(rt, client).unwrap_or_else(|| nodes::rect_of(&rt.g, client));
    nodes::write_flag(&rt.g, client, "maximised", false);
    match forget(rt, client, |kept| kept.floating.take()).map(|kept| restored(rt, client, kept)) {
        Some(before) if moves && glide::begin(rt, client, false, before, filled) => {}
        Some(before) => {
            glide::stop(rt, client);
            nodes::write_rect_all(&rt.g, client, &before);
        }
        None => glide::stop(rt, client),
    }
    true
}

/// The share of the work area's area above which a window that leaves maximised is made smaller ([`fit_restored`]).
const MAX_RESTORED_AREA: f64 = 0.8;

/// The rectangle a window that leaves maximised goes back to: `floating`, the one it floated at, unless its frame would cover more than
/// [`MAX_RESTORED_AREA`] of the work area of its output. Such a window (one that opened too big for the area and was fitted to it, or was
/// made that big) would still look maximised, so it is made smaller with its shape kept ([`fit_restored`]), never below the least size its
/// client states. Leaving maximised then gives a smaller window that can be moved.
fn restored(rt: &Runtime, client: u64, floating: Rect) -> Rect {
    look(rt.ctx, |st| {
        let inset = st.inset_of(client);
        let hints = nodes::numbers(&st.g, client, "size_hints");
        let hint = |at: usize| hints.get(at).copied().filter(|least| *least > 0.0);
        let least = (
            hint(0).map_or(0.0, |width| width + inset.left + inset.right),
            hint(1).map_or(0.0, |height| height + inset.top + inset.bottom),
        );
        Ok(st.work_area_of_client(client).map_or(floating, |area| {
            shrink(&fit_restored(&grow(&floating, &inset), &area, least), &inset)
        }))
    })
    .unwrap_or(floating)
}

/// `frame` when it covers at most [`MAX_RESTORED_AREA`] of `area`. Else made smaller with its shape kept: a frame wider than tall becomes
/// as wide as the area's width times the square root of the share, any other as tall as the area's height times it, the other side in
/// proportion. Then neither side is longer than the area's (the other side of a window shaped unlike the area can be), nor below `least`,
/// which wins over the area; at whole pixels. Its top-left corner stays where it was, moved the least way that puts it inside `area` (to
/// the area's start along a side it is as long as the area or longer).
fn fit_restored(frame: &Rect, area: &Rect, least: (f64, f64)) -> Rect {
    if frame.width <= 0.0
        || frame.height <= 0.0
        || frame.width * frame.height <= area.width * area.height * MAX_RESTORED_AREA
    {
        return *frame;
    }
    let side = MAX_RESTORED_AREA.sqrt();
    let (width, height) = if frame.width > frame.height {
        let width = area.width * side;
        (width, width * frame.height / frame.width)
    } else {
        let height = area.height * side;
        (height * frame.width / frame.height, height)
    };
    let (width, height) = (
        width.min(area.width).max(least.0).round(),
        height.min(area.height).max(least.1).round(),
    );
    let inside = |at: f64, size: f64, start: f64, room: f64| {
        if size >= room {
            start
        } else {
            at.max(start).min(start + room - size)
        }
    };
    Rect::new(
        inside(frame.x, width, area.x, area.width),
        inside(frame.y, height, area.y, area.height),
        width,
        height,
    )
}

/// The move binding (Super+drag) took a maximised window: it leaves maximised and goes back to the size it floated at, placed so the
/// press holds it at the same share of its width and height as it held the maximised window; the drag then moves it from there. False
/// when the window is not maximised, or is fullscreen. The rectangle it floated at is the one in the library's shared record, so a window
/// maximised by another plugin than the binding's goes back to its size too.
pub(crate) fn unmaximise_under(rt: &Rc<Runtime>, client: u64, press: (f64, f64)) -> bool {
    if !alive(rt, client) || !nodes::flag(&rt.g, client, "maximised") || nodes::flag(&rt.g, client, "fullscreen") {
        return false;
    }
    let at = nodes::rect_of(&rt.g, client);
    let kept = rests_of(rt, client).floating.map(|kept| restored(rt, client, kept));
    leave_maximised(rt, client, false);
    if let Some(back) = kept {
        let share = |offset: f64, size: f64| {
            if size > 0.0 {
                (offset / size).clamp(0.0, 1.0)
            } else {
                0.5
            }
        };
        let (across, down) = (share(press.0 - at.x, at.width), share(press.1 - at.y, at.height));
        // At whole pixels: the share of a size puts the window between two.
        let placed = Rect::new(
            (press.0 - across * back.width).round(),
            (press.1 - down * back.height).round(),
            back.width,
            back.height,
        );
        nodes::write_rect_all(&rt.g, client, &placed);
    }
    true
}

/// Covers the whole output and goes last among its siblings. Refused (false) when the window is fullscreen already.
fn enter_fullscreen(rt: &Rc<Runtime>, client: u64) -> bool {
    if nodes::flag(&rt.g, client, "fullscreen") {
        return false;
    }
    let output = look(rt.ctx, |st| Ok(st.output_rect_of(client))).ok().flatten();
    // A maximise or unmaximise that plays ends where it was going: that is the rectangle the window goes back to.
    let landed = glide::take(rt, client);
    if output.is_some() {
        let before = landed.unwrap_or_else(|| nodes::rect_of(&rt.g, client));
        remember(rt, client, |kept| kept.windowed = Some(before));
    }
    nodes::write_flag(&rt.g, client, "fullscreen", true);
    if let Some(output) = output {
        nodes::write_rect_all(&rt.g, client, &output);
        stack::raise(rt, client);
    }
    true
}

/// Returns the rectangle the window had before it went fullscreen, and puts the windows of its workspace that are kept above back over
/// it (a fullscreen window covered them). Refused (false) when it is not fullscreen.
fn leave_fullscreen(rt: &Rc<Runtime>, client: u64) -> bool {
    if !nodes::flag(&rt.g, client, "fullscreen") {
        return false;
    }
    nodes::write_flag(&rt.g, client, "fullscreen", false);
    if let Some(before) = forget(rt, client, |kept| kept.windowed.take()) {
        nodes::write_rect_all(&rt.g, client, &before);
    }
    stack::raise(rt, client);
    true
}

/// Hides the window and hands the keyboard on: the topmost sibling still showing, or nobody. A window that did not hold the keyboard leaves
/// it where it is. Refused (false) when it is minimised already, or on its way to being. With `window_state.maximise_motion` on the window
/// shrinks toward its target first (`tuck.rs`) and is minimised when it gets there; a restore that plays turns round.
pub(crate) fn minimise(rt: &Rc<Runtime>, client: u64) -> bool {
    if nodes::flag(&rt.g, client, "minimised") || tuck::minimising(rt, client) {
        return false;
    }
    if !tuck::minimise(rt, client) {
        nodes::write_flag(&rt.g, client, "minimised", true);
    }
    if stack::focused(rt) == Some(client) {
        let next = stack::siblings(rt, client)
            .into_iter()
            .rev()
            .find(|other| *other != client && alive(rt, *other) && !nodes::flag(&rt.g, *other, "minimised"));
        stack::focus(rt, next);
    }
    true
}

/// Shows the window again. The keyboard goes to it only when nothing holds it. Refused (false) when it is not minimised, and not on its
/// way to being. With the motion on the window grows from its target (`tuck.rs`); a minimise that plays turns round.
fn unminimise(rt: &Rc<Runtime>, client: u64) -> bool {
    if tuck::minimising(rt, client) {
        tuck::restore(rt, client);
    } else if !nodes::flag(&rt.g, client, "minimised") {
        return false;
    } else if !tuck::restore(rt, client) {
        nodes::write_flag(&rt.g, client, "minimised", false);
    }
    if stack::focused(rt).is_none() {
        stack::focus(rt, Some(client));
    }
    true
}

/// An activation: brings a minimised window back, focuses and raises it, when its workspace is the one on show.
fn present(rt: &Rc<Runtime>, client: u64) -> bool {
    if !stack::on_active_workspace(rt, client) {
        return false;
    }
    if nodes::flag(&rt.g, client, "minimised") || tuck::minimising(rt, client) {
        unminimise(rt, client);
    }
    stack::focus(rt, Some(client));
    stack::raise(rt, client);
    true
}

// ---- the drags a move or resize request starts -------------------------------------------------------------------------------------------

/// Whether the edges tile (`window_state.edge_tiling`) for a drag.
pub(super) fn edge_tiling(rt: &Runtime) -> bool {
    super::wm_settings(rt.ctx).edge_tiling
}

/// The step of a drag a request started, with the pointer at `at`.
fn step(rt: &Runtime, client: u64, origin: Pt, at: Pt) -> DragCtx {
    let bounds = nodes::rect_of(&rt.g, client);
    let edge_tiling = edge_tiling(rt);
    DragCtx {
        client: Some(client),
        position: at,
        origin,
        local: Some(Pt {
            x: at.x - bounds.x,
            y: at.y - bounds.y,
        }),
        button: 1,
        work_area: work_area(rt.ctx, Some(client)),
        edge_tiling,
    }
}

/// The side of the window a resize request takes hold of: the corner the pointer is near, or the nearest side.
fn resize_grip(bounds: &Rect, at: Pt) -> u32 {
    let (x, y) = (at.x - bounds.x, at.y - bounds.y);
    let near_x = x.min(bounds.width - x);
    let near_y = y.min(bounds.height - y);
    if near_x <= RESIZE_CORNER_ZONE && near_y <= RESIZE_CORNER_ZONE {
        return match (y < bounds.height / 2.0, x < bounds.width / 2.0) {
            (true, true) => 2,
            (true, false) => 3,
            (false, true) => 4,
            (false, false) => 5,
        };
    }
    1
}

/// Starts the drag of `rule` for `client`, following the seat's pointer from `pressed` (the root's coordinates), or from where the pointer
/// is when that is `None`. False when none starts.
fn begin(rt: &Rc<Runtime>, client: u64, pressed: Option<Pt>, make: impl FnOnce(&Rect, Pt) -> DragRule) -> bool {
    if !draggable(rt, client) {
        return false;
    }
    start_drag(rt, client, make, false, pressed)
}

/// Whether `client` is a window a move or resize drag takes: alive, and neither tiled, fullscreen nor maximised.
fn draggable(rt: &Rc<Runtime>, client: u64) -> bool {
    alive(rt, client)
        && !["tiled", "fullscreen", "maximised"]
            .iter()
            .any(|flag| nodes::flag(&rt.g, client, flag))
}

/// Starts the drag of `rule` for `client` from `pressed`, or from where the seat's pointer is when that is `None`. A drag `by_frame` (one
/// a press on a frame started) ends at the frame's release and has no time limit. False when none starts.
///
/// A plugin hears its press after the pointer has gone on: a drag that starts from the press's place takes the pointer's whole way.
/// A drag of `client` that already follows the same press is kept: GTK sends its `move` request twice for one press, and starting again
/// from the press would add the way the window has already gone to it a second time.
fn start_drag(
    rt: &Rc<Runtime>,
    client: u64,
    make: impl FnOnce(&Rect, Pt) -> DragRule,
    by_frame: bool,
    pressed: Option<Pt>,
) -> bool {
    let pointer = match pressed {
        Some(at) => at,
        None => {
            let Some((x, y)) = rt.pointer_place() else {
                return false;
            };
            Pt { x, y }
        }
    };
    if pressed.is_some()
        && rt
            .policy
            .borrow()
            .requests
            .drag
            .as_ref()
            .is_some_and(|drag| drag.client == client && drag.origin == pointer && drag.by_frame == by_frame)
    {
        return true;
    }
    let Ok(std) = lookup_quiet(rt.ctx) else {
        return false;
    };
    // The drag takes the window from where it is drawn.
    glide::stop(rt, client);
    if rt.policy.borrow().requests.drag.is_some() {
        end(rt);
    }
    // A runtime that did not start the stock answers still follows the pointer for the drags it starts.
    if listen_to_pointer(rt).is_err() {
        return false;
    }
    let rule = make(&nodes::rect_of(&rt.g, client), pointer);
    let mut held = RuleDrag::new(rule);
    if !held.start(&std, &step(rt, client, pointer, pointer)) {
        return false;
    }
    let started = clock(rt);
    rt.policy.borrow_mut().requests.drag = Some(RequestDrag {
        client,
        rule: held,
        origin: pointer,
        started,
        last: pointer,
        by_frame,
    });
    rt.schedule();
    true
}

/// The rule of every move drag the requests start: a drop on a screen edge tiles the window when the seat's `edge_tiling` is on.
fn move_rule(_: &Rect, _: Pt) -> DragRule {
    DragRule::Move {
        snap: Some(SNAP_MARGIN),
    }
}

/// Starts the stock move drag for `client`, following the seat's pointer from `pressed` (the root's coordinates), or from where the pointer
/// is when that is `None`. A move that a held press backs (`pressed`: a client that draws its own title bar asks for it when it is dragged
/// by it) first floats a maximised or snapped window under the pointer, as a drag of its titlebar does ([`float_for_move`]). A move with
/// no press behind it (a client's request with no button held, a plugin's `begin_move`) leaves a maximised window alone, as it leaves a
/// tiled or fullscreen one. False when none starts.
pub(super) fn begin_move(rt: &Rc<Runtime>, client: u64, pressed: Option<Pt>) -> bool {
    match pressed {
        Some(at) => float_for_move(rt, client, at) && start_drag(rt, client, move_rule, false, pressed),
        None => begin(rt, client, None, move_rule),
    }
}

/// Starts the stock resize drag for `client`, following the seat's pointer from `pressed` (the root's coordinates), or from where the
/// pointer is when that is `None`. The drag moves `sides` (the side or corner the window named), or, with none, the corner or the side
/// the drag's start is nearest.
pub(super) fn begin_resize(rt: &Rc<Runtime>, client: u64, pressed: Option<Pt>, sides: Option<Sides>) -> bool {
    begin(rt, client, pressed, |bounds, at| DragRule::Resize {
        grip: sides.map_or_else(|| GripChoice::from_member(resize_grip(bounds, at)), GripChoice::Fixed),
    })
}

/// Starts the stock resize drag for `client` from a press on a frame's resize handle at `pressed` (the root's coordinates): the corner or
/// the side is chosen from there, and the window takes the pointer's whole way from there. It has no time limit; the frame ends it at the
/// press's release. False when none starts.
pub(super) fn begin_frame_resize(rt: &Rc<Runtime>, client: u64, pressed: Pt) -> bool {
    if !draggable(rt, client) {
        return false;
    }
    start_drag(
        rt,
        client,
        |bounds, at| DragRule::Resize {
            grip: GripChoice::from_member(resize_grip(bounds, at)),
        },
        true,
        Some(pressed),
    )
}

/// Starts the stock move drag for `client` from its titlebar, as a `move` request does: the window follows the seat's pointer from
/// `pressed`, where the press went down in the root's coordinates, and a drop at a screen edge tiles it when the seat's `edge_tiling` is
/// on. A maximised or snapped window first floats under the pointer ([`float_for_move`]). False when none starts: the window is gone or
/// fullscreen, or a tiling layout places it.
pub(crate) fn begin_frame_move(rt: &Rc<Runtime>, client: u64, pressed: Pt) -> bool {
    float_for_move(rt, client, pressed) && start_drag(rt, client, move_rule, true, Some(pressed))
}

/// Takes `client` out of maximised, or out of its snap zone, for a move whose press went down at `pressed` (the root's coordinates): it
/// goes back to the size it floated at (made smaller when that would cover most of the work area, [`restored`]), placed so the press
/// holds it at the same share of its width, at whole pixels, with its top where it was. It goes at once, with no motion even when
/// `maximise_motion` is on, so the drag that follows moves the window from there and nothing else moves it. A floating window is left as
/// it is. False when no move takes the window: it is gone or fullscreen, or a tiling layout places it.
fn float_for_move(rt: &Rc<Runtime>, client: u64, pressed: Pt) -> bool {
    if !alive(rt, client) || nodes::flag(&rt.g, client, "fullscreen") {
        return false;
    }
    let x = pressed.x;
    let at = nodes::rect_of(&rt.g, client);
    let floated = if nodes::flag(&rt.g, client, "maximised") {
        let kept = rests_of(rt, client).floating.map(|kept| restored(rt, client, kept));
        leave_maximised(rt, client, false);
        kept
    } else {
        let snap = look(rt.ctx, |st| Ok(st.snap_of(client))).ok().flatten();
        if snap.is_some() {
            let _ = edit(rt.ctx, |st| Ok(st.unsnap_client(client, true, false)));
        }
        snap.map(|snap| snap.floating)
    };
    let moved = match floated {
        Some(back) => {
            let share = if at.width > 0.0 {
                ((x - at.x) / at.width).clamp(0.0, 1.0)
            } else {
                0.5
            };
            Rect::new((x - share * back.width).round(), at.y, back.width, back.height)
        }
        None if nodes::flag(&rt.g, client, "tiled") => return false,
        None => at,
    };
    nodes::write_rect(&rt.g, client, &moved);
    true
}

/// Moves the drag to the pointer's place now. A window that is gone or an expired limit ends the drag.
fn follow(rt: &Rc<Runtime>, ending: bool) {
    let Some(mut drag) = rt.policy.borrow_mut().requests.drag.take() else {
        return;
    };
    let Ok(std) = lookup_quiet(rt.ctx) else {
        return;
    };
    if !alive(rt, drag.client) {
        return;
    }
    if !ending && !drag.by_frame && clock(rt) - drag.started >= REQUEST_DRAG_LIMIT_MS {
        rt.policy.borrow_mut().requests.drag = Some(drag);
        end(rt);
        return;
    }
    if let Some((x, y)) = rt.pointer_place() {
        let at = Pt { x, y };
        if at != drag.last {
            drag.last = at;
            let event = step(rt, drag.client, drag.origin, at);
            drag.rule.update(&std, &event);
        }
    }
    rt.policy.borrow_mut().requests.drag = Some(drag);
}

/// Ends the drag after one last step to where the pointer is. The runtime's timer was set for the drag's limit, so the end asks for a
/// turn: the turn plans the wake again and drops the limit when nothing else waits.
fn end(rt: &Rc<Runtime>) {
    if rt.policy.borrow().requests.drag.is_none() {
        return;
    }
    follow(rt, true);
    let Some(mut drag) = rt.policy.borrow_mut().requests.drag.take() else {
        return;
    };
    rt.schedule();
    if !alive(rt, drag.client) {
        return;
    }
    if let Ok(std) = lookup_quiet(rt.ctx) {
        let event = step(rt, drag.client, drag.origin, drag.last);
        drag.rule.end(&std, &event);
    }
}

/// The pointer's button edges on a window: a press or a release ends the drag a request started. A drag a press on a frame started
/// (`by_frame`) is not ended by a press: the window's edge for the very press that started it can arrive after the frame's plugin
/// started it, and the frame ends it at the release.
pub(crate) fn pointer_edge(rt: &Rc<Runtime>, kind: &str) {
    if !started(rt) {
        return;
    }
    let by_frame = rt
        .policy
        .borrow()
        .requests
        .drag
        .as_ref()
        .is_some_and(|drag| drag.by_frame);
    if kind == "release" || (kind == "press" && !by_frame) {
        end(rt);
    }
}

/// The generation ended with a drag a request started: its window is resized no more.
pub(super) fn end_generation(rt: &Runtime) {
    if let Some(drag) = &rt.policy.borrow().requests.drag {
        nodes::write_texts(&rt.g, drag.client, "resize_edges", &[]);
    }
}

/// The drag follows the pointer once a turn of the runtime.
pub(crate) fn turn(rt: &Rc<Runtime>) {
    if rt.policy.borrow().requests.drag.is_some() {
        follow(rt, false);
    }
}

/// The seat's pointer moved: a drag a request started follows it at once, so the window's place leaves with the turn that heard the
/// pointer rather than with a toolkit turn after it, which the compositor would draw a frame later.
fn pointer_moved(rt: &Rc<Runtime>) {
    if rt.policy.borrow().requests.drag.is_some() {
        follow(rt, false);
    }
}

/// How long until the drag's limit, in milliseconds. The pointer moves the drag itself (`pointer_moved`), so the limit is all a drag
/// that holds still waits for. The titlebar's drag has none.
pub(crate) fn wake_in(rt: &Runtime) -> Option<u64> {
    let started = rt
        .policy
        .borrow()
        .requests
        .drag
        .as_ref()
        .filter(|drag| !drag.by_frame)
        .map(|drag| drag.started)?;
    let left = (started + REQUEST_DRAG_LIMIT_MS - clock(rt)).max(0.0);
    Some(left.ceil() as u64)
}

// ---- the classes ----------------------------------------------------------------------------------------------------------------------

/// A listener as a plugin gave it.
fn listener_of(cx: &gnoblin_object::server::Cx<'_>, value: &Val) -> Res<HeldListener> {
    let obj = value.object()?;
    let plugin = cx.plugin(obj)?;
    Ok(HeldListener { obj, plugin })
}

fn rects_val(kept: Rests) -> Val {
    record(vec![
        kept.floating.as_ref().map_or(Val::None, rect_val),
        kept.windowed.as_ref().map_or(Val::None, rect_val),
    ])
}

pub(super) fn register(builder: &mut Builder) {
    let _ = builder
        .class::<ClientAsk>("client_request")
        .ctor(|_cx, _inits| {
            Err(Fail::refused(
                ErrorCode::Unsupported,
                "the library makes a request when a window asks",
            ))
        })
        .get("kind", |h, _| Ok(enumeration(h.kind)))
        .get("client", |h, _| Ok(Val::Text(h.client.to_string())))
        .get("x", |h, _| Ok(Val::Double(h.x)))
        .get("y", |h, _| Ok(Val::Double(h.y)))
        .get("edge", |h, _| Ok(h.edge.map_or(Val::None, enumeration)))
        .get("handled", |h, _| Ok(Val::Bool(h.handled)))
        .method("handle", |h, _, _| {
            h.handled = true;
            Ok(Val::None)
        });
    let _ = builder
        .class::<Told>("window_state")
        .ctor(|cx, _inits| {
            // The moves of windows are told to every object a plugin makes (`moves.rs`), until it ends.
            let (ctx, key) = (cx.ctx(), crate::state::next_id());
            crate::generation::hold(ctx, crate::generation::Kind::WindowState, key, cx.me());
            Ok(Told { ctx, key })
        })
        .get("started", |_, cx| Ok(Val::Bool(started(&*runtime_of(cx)?))))
        .get("dragging", |_, cx| {
            Ok(Val::Bool(runtime_of(cx)?.policy.borrow().requests.drag.is_some()))
        })
        .get("resize_corner_zone", |_, _| Ok(Val::Double(RESIZE_CORNER_ZONE)))
        .get("drag_limit_ms", |_, _| Ok(Val::Double(REQUEST_DRAG_LIMIT_MS)))
        .get("now", |_, cx| {
            Ok(runtime_of(cx)?
                .policy
                .borrow()
                .requests
                .now
                .clone()
                .map_or(Val::None, Val::Closure))
        })
        .set("now", |_, cx, value| {
            runtime_of(cx)?.policy.borrow_mut().requests.now = if value.is_none() {
                None
            } else {
                Some(Rc::clone(value.closure()?))
            };
            Ok(())
        })
        .get("edge_tiling", |_, cx| {
            Ok(Val::Bool(super::wm_settings(cx.ctx()).edge_tiling))
        })
        .set("edge_tiling", |_, cx, value| {
            let on = value.bool()?;
            edit(cx.ctx(), |st| {
                st.wm.edge_tiling = on;
                Ok(())
            })
        })
        .get("maximise_motion", |_, cx| {
            Ok(Val::Bool(super::wm_settings(cx.ctx()).maximise_motion))
        })
        .set("maximise_motion", |_, cx, value| {
            let on = value.bool()?;
            edit(cx.ctx(), |st| {
                st.wm.maximise_motion = on;
                Ok(())
            })
        })
        .get("maximise_duration", |_, cx| {
            Ok(Val::Double(super::wm_settings(cx.ctx()).maximise_ms))
        })
        .set("maximise_duration", |_, cx, value| {
            let ms = value.double()?;
            if !glide::DURATION_RANGE_MS.contains(&ms) {
                return Err(Fail::type_error(format!(
                    "`maximise_duration` takes a number of milliseconds from {} to {}, got {ms}",
                    glide::DURATION_RANGE_MS.start(),
                    glide::DURATION_RANGE_MS.end()
                )));
            }
            edit(cx.ctx(), |st| {
                st.wm.maximise_ms = ms;
                Ok(())
            })
        })
        .get("maximise_easing", |_, cx| {
            Ok(enumeration(super::wm_settings(cx.ctx()).maximise_easing.to_enum()))
        })
        .set("maximise_easing", |_, cx, value| {
            let value = value.enum_value()?;
            let Some(curve) = glide::Curve::from_enum(value) else {
                return Err(Fail::type_error(format!("{value} is not a motion_easing")));
            };
            edit(cx.ctx(), |st| {
                st.wm.maximise_easing = curve;
                Ok(())
            })
        })
        .get("minimise_duration", |_, cx| {
            Ok(Val::Double(super::wm_settings(cx.ctx()).minimise_ms))
        })
        .set("minimise_duration", |_, cx, value| {
            let ms = value.double()?;
            if !glide::DURATION_RANGE_MS.contains(&ms) {
                return Err(Fail::type_error(format!(
                    "`minimise_duration` takes a number of milliseconds from {} to {}, got {ms}",
                    glide::DURATION_RANGE_MS.start(),
                    glide::DURATION_RANGE_MS.end()
                )));
            }
            edit(cx.ctx(), |st| {
                st.wm.minimise_ms = ms;
                Ok(())
            })
        })
        .get("minimise_easing", |_, cx| {
            Ok(enumeration(super::wm_settings(cx.ctx()).minimise_easing.to_enum()))
        })
        .set("minimise_easing", |_, cx, value| {
            let value = value.enum_value()?;
            let Some(curve) = glide::Curve::from_enum(value) else {
                return Err(Fail::type_error(format!("{value} is not a motion_easing")));
            };
            edit(cx.ctx(), |st| {
                st.wm.minimise_easing = curve;
                Ok(())
            })
        })
        .get("move_limit", |_, cx| {
            Ok(runtime_of(cx)?
                .policy
                .borrow()
                .requests
                .move_limit
                .clone()
                .map_or(Val::None, Val::Closure))
        })
        .set("move_limit", |_, cx, value| {
            runtime_of(cx)?.policy.borrow_mut().requests.move_limit = if value.is_none() {
                None
            } else {
                Some(Rc::clone(value.closure()?))
            };
            Ok(())
        })
        .get("titlebar_double_click", |_, cx| {
            Ok(enumeration(super::wm_settings(cx.ctx()).double_click))
        })
        .set("titlebar_double_click", |_, cx, value| {
            let action = titlebar_action(&value)?;
            edit(cx.ctx(), |st| {
                st.wm.double_click = action;
                Ok(())
            })
        })
        .get("titlebar_middle_click", |_, cx| {
            Ok(enumeration(super::wm_settings(cx.ctx()).middle_click))
        })
        .set("titlebar_middle_click", |_, cx, value| {
            let action = titlebar_action(&value)?;
            edit(cx.ctx(), |st| {
                st.wm.middle_click = action;
                Ok(())
            })
        })
        .get("titlebar_right_click", |_, cx| {
            Ok(enumeration(super::wm_settings(cx.ctx()).right_click))
        })
        .set("titlebar_right_click", |_, cx, value| {
            let action = titlebar_action(&value)?;
            edit(cx.ctx(), |st| {
                st.wm.right_click = action;
                Ok(())
            })
        })
        .method("start", |_, cx, _| {
            let rt = runtime_of(cx)?;
            if rt.policy.borrow().requests.started {
                return Ok(Val::None);
            }
            listen_to_pointer(&rt).map_err(crate::runtime::core_fail)?;
            let mut policy = rt.policy.borrow_mut();
            policy.requests.started = true;
            policy.requests.owner = Some(cx.me());
            drop(policy);
            rt.schedule();
            Ok(Val::None)
        })
        .method("add_listener", |_, cx, args| {
            let rt = runtime_of(cx)?;
            let listener = listener_of(cx, &args[0])?;
            let client = optional_client_node(cx.ctx(), "add_listener", args.get(1))?;
            cx.hold(listener.obj)?;
            let mut policy = rt.policy.borrow_mut();
            match client {
                Some(client) => policy.requests.own.push((client, listener)),
                None => policy.requests.all.push(listener),
            }
            Ok(Val::None)
        })
        .method("remove_listener", |_, cx, args| {
            let rt = runtime_of(cx)?;
            let obj = args[0].object()?;
            let mut gone = 0;
            {
                let mut policy = rt.policy.borrow_mut();
                let before = policy.requests.all.len() + policy.requests.own.len();
                policy.requests.all.retain(|held| held.obj != obj);
                policy.requests.own.retain(|(_, held)| held.obj != obj);
                gone += before - policy.requests.all.len() - policy.requests.own.len();
            }
            for _ in 0..gone {
                cx.unhold(obj);
            }
            Ok(Val::None)
        })
        .method("answer", |_, cx, args| {
            let rt = runtime_of(cx)?;
            let client = client_node(cx.ctx(), "answer", &args[0])?;
            // A listener that answers the request in flight with the stock answer starts its drag from the press it named, and a
            // resize from the edge it named.
            let from = rt
                .policy
                .borrow()
                .requests
                .asking
                .filter(|(asking, _)| *asking == client)
                .map(|(_, from)| from)
                .unwrap_or_default();
            answer(&rt, client, args[1].enum_value()?, from);
            Ok(Val::None)
        })
        .method("maximise", |_, cx, args| {
            Ok(Val::Bool(maximise(
                &runtime_of(cx)?,
                client_node(cx.ctx(), "maximise", &args[0])?,
            )))
        })
        .method("unmaximise", |_, cx, args| {
            Ok(Val::Bool(unmaximise(
                &runtime_of(cx)?,
                client_node(cx.ctx(), "unmaximise", &args[0])?,
            )))
        })
        .method("enter_fullscreen", |_, cx, args| {
            Ok(Val::Bool(enter_fullscreen(
                &runtime_of(cx)?,
                client_node(cx.ctx(), "enter_fullscreen", &args[0])?,
            )))
        })
        .method("leave_fullscreen", |_, cx, args| {
            Ok(Val::Bool(leave_fullscreen(
                &runtime_of(cx)?,
                client_node(cx.ctx(), "leave_fullscreen", &args[0])?,
            )))
        })
        .method("minimise", |_, cx, args| {
            Ok(Val::Bool(minimise(
                &runtime_of(cx)?,
                client_node(cx.ctx(), "minimise", &args[0])?,
            )))
        })
        .method("unminimise", |_, cx, args| {
            Ok(Val::Bool(unminimise(
                &runtime_of(cx)?,
                client_node(cx.ctx(), "unminimise", &args[0])?,
            )))
        })
        .method("present", |_, cx, args| {
            Ok(Val::Bool(present(
                &runtime_of(cx)?,
                client_node(cx.ctx(), "present", &args[0])?,
            )))
        })
        .method("raise", |_, cx, args| {
            stack::raise(&*runtime_of(cx)?, client_node(cx.ctx(), "raise", &args[0])?);
            Ok(Val::None)
        })
        .method("lower", |_, cx, args| {
            stack::lower(&*runtime_of(cx)?, client_node(cx.ctx(), "lower", &args[0])?);
            Ok(Val::None)
        })
        .method("begin_move", |_, cx, args| {
            Ok(Val::Bool(begin_move(
                &runtime_of(cx)?,
                client_node(cx.ctx(), "begin_move", &args[0])?,
                None,
            )))
        })
        .method("begin_resize", |_, cx, args| {
            Ok(Val::Bool(begin_resize(
                &runtime_of(cx)?,
                client_node(cx.ctx(), "begin_resize", &args[0])?,
                None,
                None,
            )))
        })
        .method("kept", |_, cx, args| {
            let rt = runtime_of(cx)?;
            let client = client_node(cx.ctx(), "kept", &args[0])?;
            Ok(rects_val(rests_of(&rt, client)))
        })
        .method("keep", |_, cx, args| {
            let rt = runtime_of(cx)?;
            let fields = args[1].record()?;
            let client = client_node(cx.ctx(), "keep", &args[0])?;
            let take = |at: usize| -> Res<Option<Rect>> {
                fields.get(at).filter(|value| !value.is_none()).map(rect_in).transpose()
            };
            let (floating, windowed) = (take(0)?, take(1)?);
            remember(&rt, client, |kept| {
                if floating.is_some() {
                    kept.floating = floating;
                }
                if windowed.is_some() {
                    kept.windowed = windowed;
                }
            });
            Ok(Val::None)
        })
        .method("begin_frame_move", |_, cx, args| {
            let client = client_node(cx.ctx(), "begin_frame_move", &args[0])?;
            let pressed = Pt {
                x: args[1].double()?,
                y: args[2].double()?,
            };
            Ok(Val::Bool(begin_frame_move(&runtime_of(cx)?, client, pressed)))
        })
        .method("begin_frame_resize", |_, cx, args| {
            let client = client_node(cx.ctx(), "begin_frame_resize", &args[0])?;
            let pressed = Pt {
                x: args[1].double()?,
                y: args[2].double()?,
            };
            Ok(Val::Bool(begin_frame_resize(&runtime_of(cx)?, client, pressed)))
        })
        .method("end_drag", |_, cx, _| {
            end(&runtime_of(cx)?);
            Ok(Val::None)
        });
}

/// The seat reports the pointer; a drag a request started follows it, so each move asks the runtime for a turn while one runs. The
/// runtime listens once, from its first drag or from `start`, whichever comes first.
fn listen_to_pointer(rt: &Rc<Runtime>) -> Result<(), gnoblin_core::host::CoreError> {
    if !rt.policy.borrow().requests.listening.is_empty() {
        return Ok(());
    }
    let mut listening = Vec::new();
    for property in ["pointer_x", "pointer_y"] {
        let weak = Rc::downgrade(rt);
        listening.push(
            rt.g.on_class_property_changed("seat", property, move |_, _node, _value| {
                if let Some(rt) = weak.upgrade() {
                    pointer_moved(&rt);
                }
            })?,
        );
    }
    rt.policy.borrow_mut().requests.listening = listening;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_that_covers_at_most_four_fifths_of_the_area_is_given_back_as_it_was() {
        let area = Rect::new(0.0, 30.0, 1024.0, 682.0);
        let frame = Rect::new(40.0, 60.0, 800.0, 600.0);
        assert_eq!(fit_restored(&frame, &area, (0.0, 0.0)), frame);
    }

    #[test]
    fn a_frame_that_covers_more_is_made_smaller_with_its_shape_kept_from_its_longer_side() {
        // A window that opened too big and was fitted to the area: it would look maximised.
        let area = Rect::new(0.0, 30.0, 640.0, 394.0);
        assert_eq!(
            fit_restored(&area, &area, (0.0, 0.0)),
            Rect::new(0.0, 30.0, 572.0, 352.0)
        );
        // Taller than wide: the height is the area's times the square root of four fifths.
        let tall = Rect::new(10.0, 40.0, 800.0, 1000.0);
        let room = Rect::new(0.0, 0.0, 1000.0, 800.0);
        assert_eq!(
            fit_restored(&tall, &room, (0.0, 0.0)),
            Rect::new(10.0, 40.0, 572.0, 716.0)
        );
    }

    #[test]
    fn the_smaller_frame_keeps_its_corner_inside_the_area_and_the_least_size() {
        let area = Rect::new(0.0, 30.0, 640.0, 394.0);
        let off = Rect::new(100.0, 100.0, 800.0, 600.0);
        assert_eq!(
            fit_restored(&off, &area, (0.0, 0.0)),
            Rect::new(68.0, 30.0, 572.0, 394.0),
            "moved in by the least way; its shape would make it taller than the area, so it is as tall as the area"
        );
        assert_eq!(
            fit_restored(&area, &area, (600.0, 0.0)),
            Rect::new(0.0, 30.0, 600.0, 352.0)
        );
    }

    #[test]
    fn a_side_the_shape_would_make_longer_than_the_area_is_the_areas() {
        // A browser restored from 1024 by 782 into a work area 682 high: as wide as the area times the square root of four fifths,
        // and as tall as the area, not the 700 its shape asks for.
        let area = Rect::new(0.0, 30.0, 1024.0, 682.0);
        let browser = Rect::new(0.0, 30.0, 1024.0, 782.0);
        assert_eq!(
            fit_restored(&browser, &area, (0.0, 0.0)),
            Rect::new(0.0, 30.0, 916.0, 682.0)
        );
        // The least size the client states wins over the area.
        assert_eq!(
            fit_restored(&browser, &area, (0.0, 700.0)),
            Rect::new(0.0, 30.0, 916.0, 700.0)
        );
    }
}
