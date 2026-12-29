//! The window policy of the native std: what the desktop does with focus, with the requests a window makes, with a window the keyboard moves,
//! with the edges a dragged window snaps to, and with the touchpad gestures and pointer drags that act on windows and workspaces.
//!
//! Each piece that watches the desktop is a service with a `start`, and does nothing before it, so a plugin that has a policy of its own never
//! starts this one and two policies never answer one request. Nothing starts by itself: with no plugin starting `focus_policy`, no window
//! takes the keyboard by policy (the bundled `window-state` plugin starts it):
//!
//! - `focus`: `focus_policy`, the focus modes, raise on click and auto raise, and the timers they need;
//! - `requests`: `window_state`, the router of the requests a window makes (the first listener that handles one answers it, the stock policy
//!   last) and the stock answers (maximise, fullscreen, minimise, activate, raise, lower, close, and the drags a move or resize request starts);
//! - `reposition`: `repositioning`, the keyboard move and resize modes;
//! - `moves`: the signals that tell every plugin of a window's move (`window_state.move_started`, `move_updated`, `move_ended`);
//! - `snap`: where a dragged window tiles to;
//! - `tile`: how a window is snapped, with the motion of a maximise;
//! - `drags`: the pointer drags the library runs itself (`move_binding`, `resize_binding`, `swap_binding`, `split_resize_binding`);
//! - `gesture_actions` and `slide`: the touchpad gestures that run actions, and the three-finger workspace slide;
//! - `binding`: what those bindings share, and how one becomes a binding of the core's input matcher;
//! - `stack`: the windows as a stack, and who holds the keyboard.
//!
//! The runtime (`crate::runtime`) is what hears the compositor, so the policy hangs on its turn and its events: the requests of windows,
//! the pointer's edges on windows, the keys of the keyboard mode, and the turn that runs the timers.

mod binding;
mod drags;
mod focus;
mod gesture_actions;
mod glide;
mod moves;
mod reposition;
mod requests;
mod slide;
mod snap;
mod stack;
mod tuck;
mod tile;

use std::rc::Rc;

use gnoblin_object::server::Builder;

use crate::runtime::{Runtime, TreeSignal};

pub(crate) use glide::{Glide, move_to};
pub(crate) use tuck::Tuck;
pub(crate) use moves::{Move, announce as announce_move};
pub(crate) use tile::tile_client;

/// What the policy keeps for one generation.
#[derive(Default)]
pub(crate) struct PolicyWorld {
    focus: focus::Focus,
    requests: requests::WindowRequests,
    reposition: reposition::KeyMode,
    /// The windows whose maximise or unmaximise motion this runtime writes (`glide.rs`).
    glides: Vec<u64>,
    /// The windows whose minimise or restore motion this runtime writes (`tuck.rs`).
    tucks: Vec<u64>,
}

/// `titlebar_action`'s values, counted from 1 in the catalog's order.
pub(crate) const TITLEBAR_TOGGLE_MAXIMIZE: u32 = 1;
pub(crate) const TITLEBAR_TOGGLE_MAXIMIZE_HORIZONTALLY: u32 = 2;
pub(crate) const TITLEBAR_TOGGLE_MAXIMIZE_VERTICALLY: u32 = 3;
pub(crate) const TITLEBAR_MINIMIZE: u32 = 4;
pub(crate) const TITLEBAR_LOWER: u32 = 5;
pub(crate) const TITLEBAR_MENU: u32 = 6;
pub(crate) const TITLEBAR_NONE: u32 = 7;

/// `motion_easing`'s values, counted from 1 in the catalog's order.
pub(crate) const EASING_LINEAR: u32 = 1;
pub(crate) const EASING_EASE_OUT_QUAD: u32 = 2;
pub(crate) const EASING_EASE_OUT_CUBIC: u32 = 3;
pub(crate) const EASING_EASE_OUT_EXPO: u32 = 4;

/// The window management settings a plugin gives the library (the bundled `window-state` plugin: its block of `config.kdl`). They are
/// the library's, one value for the session, so the focus policy of one plugin and the titlebar of another read the same.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WmSettings {
    /// `focus_policy.settings`.
    pub(crate) focus: focus::Settings,
    /// `window_state.edge_tiling`: a move drag dropped at a screen edge tiles the window.
    pub(crate) edge_tiling: bool,
    /// `window_state.maximise_motion`: maximise, unmaximise, minimise, restore and snap play a short motion.
    pub(crate) maximise_motion: bool,
    /// `window_state.maximise_duration`: how long the whole maximise or unmaximise motion takes, in milliseconds.
    pub(crate) maximise_ms: f64,
    /// `window_state.maximise_easing`: the curve of the motion's progress over time.
    pub(crate) maximise_easing: glide::Curve,
    /// `window_state.minimise_duration`: how long the whole minimise or restore motion takes, in milliseconds.
    pub(crate) minimise_ms: f64,
    /// `window_state.minimise_easing`: the curve of the minimise and restore motion.
    pub(crate) minimise_easing: glide::Curve,
    /// `window_state.titlebar_double_click`, `titlebar_middle_click` and `titlebar_right_click`: `titlebar_action` values.
    pub(crate) double_click: u32,
    pub(crate) middle_click: u32,
    pub(crate) right_click: u32,
}

impl Default for WmSettings {
    /// The documented defaults (`docs/guides/window-management.md`).
    fn default() -> WmSettings {
        WmSettings {
            focus: focus::Settings::default(),
            edge_tiling: true,
            maximise_motion: false,
            maximise_ms: glide::DEFAULT_MS,
            maximise_easing: glide::Curve::default(),
            minimise_ms: glide::DEFAULT_MS,
            minimise_easing: glide::Curve::default(),
            double_click: TITLEBAR_TOGGLE_MAXIMIZE,
            middle_click: TITLEBAR_LOWER,
            right_click: TITLEBAR_MENU,
        }
    }
}

/// The settings in force.
pub(crate) fn wm_settings(ctx: gnoblin_core_abi::GnoblinCtx) -> WmSettings {
    crate::object::record::look(ctx, |st| Ok(st.wm)).unwrap_or_default()
}

/// The rectangle a move may put `client` at: what the plugin that set `window_state.move_limit` answers for `rect` (the content
/// rectangle the move would write; `source` is `drag` or `keyboard`), else `rect`. A limit that throws, or answers a rectangle that is not finite, is reported and
/// ignored: a move is never lost to a plugin's mistake. Nothing in the library holds a window inside anything by itself.
///
/// The limit is read from the generations that share the library's state, so the plugin that limits moves need not be the one whose
/// drag or keys make them. Call it outside any borrow of the library's state: the limit may ask the library about the window.
pub(crate) fn limit_move(
    ctx: gnoblin_core_abi::GnoblinCtx,
    client: u64,
    source: &str,
    rect: gnoblin_core::host::Rect,
) -> gnoblin_core::host::Rect {
    let Ok(Some(model)) = crate::generation::model_of(ctx) else {
        return rect;
    };
    for generation in crate::generation::sharing(&model) {
        let Some(rt) = generation.runtime() else {
            continue;
        };
        let Some(limit) = requests::move_limit(&rt) else {
            continue;
        };
        let answer = limit
            .call(
                0,
                &[
                    gnoblin_object::Val::Text(client.to_string()),
                    gnoblin_object::Val::Text(source.to_owned()),
                    stack::rect_val(&rect),
                ],
            )
            .and_then(|answer| stack::rect_in(&answer));
        return match answer {
            Ok(limited)
                if [limited.x, limited.y, limited.width, limited.height]
                    .iter()
                    .all(|n| n.is_finite()) =>
            {
                limited
            }
            Ok(_) => {
                rt.warn("a move limit answered a rectangle that is not finite");
                rect
            }
            Err(fail) => {
                rt.warn(&format!("a move limit threw: {}", fail.message));
                rect
            }
        };
    }
    rect
}

/// [`limit_move`] for a move of `client` that takes the windows it is attached to along (`attached.rs`): each of them is limited to
/// where the move would put it, and the move is cut to the shortest of the answers on each axis, so no window of the pair goes where the
/// limit would not have it. For a window that is attached to nothing it is `limit_move`. Call it outside any borrow of the library's state.
pub(crate) fn limit_move_attached(
    ctx: gnoblin_core_abi::GnoblinCtx,
    client: u64,
    source: &str,
    rect: gnoblin_core::host::Rect,
) -> gnoblin_core::host::Rect {
    use gnoblin_core::host::Rect;
    let limited = limit_move(ctx, client, source, rect);
    let held = crate::object::record::look(ctx, |st| {
        let attached = st
            .attachments_of(client)
            .into_iter()
            .map(|window| (window, crate::nodes::rect_of(&st.g, window)))
            .collect::<Vec<_>>();
        Ok((crate::nodes::rect_of(&st.g, client), attached))
    });
    let Ok((at, attached)) = held else {
        return limited;
    };
    // The distance the limit allows a window along one axis: none that turns back, and none that is longer than the move asks.
    let shorter = |asked: f64, allowed: f64| {
        if asked * allowed > 0.0 {
            asked.abs().min(allowed.abs()).copysign(asked)
        } else {
            0.0
        }
    };
    let (mut dx, mut dy) = (limited.x - at.x, limited.y - at.y);
    for (window, own) in attached {
        let allowed = limit_move(
            ctx,
            window,
            source,
            Rect::new(own.x + dx, own.y + dy, own.width, own.height),
        );
        dx = shorter(dx, allowed.x - own.x);
        dy = shorter(dy, allowed.y - own.y);
    }
    Rect::new(at.x + dx, at.y + dy, limited.width, limited.height)
}

/// Implements the classes of the policy.
pub(crate) fn register(builder: &mut Builder) {
    focus::register(builder);
    requests::register(builder);
    reposition::register(builder);
    snap::register(builder);
    binding::register_base(builder);
    drags::register(builder);
    gesture_actions::register(builder);
    slide::register(builder);
}

/// Whether a plugin runs the focus policy over the object model of the generation `ctx`: any live generation that shares it (the
/// plugin host's model is shared by every plugin, so `window-state` starting the policy counts for the workspaces another plugin
/// shows). std moves the keyboard by itself (a workspace shown, a window moved off its output, an output come back) only while one
/// does: with no plugin focusing windows, the keyboard stays where it is. A policy borrowed at the moment is one that runs, since
/// only its own code holds it.
pub(crate) fn focus_runs(ctx: gnoblin_core_abi::GnoblinCtx) -> bool {
    let Ok(Some(model)) = crate::generation::model_of(ctx) else {
        return false;
    };
    crate::generation::sharing(&model)
        .iter()
        .filter_map(|generation| generation.runtime())
        .any(|rt| focus::runs(&rt))
}

/// A request a window made. Answers whether a listener handled it.
pub(crate) fn on_request(rt: &Rc<Runtime>, raw: &TreeSignal) -> bool {
    requests::on_request(rt, raw.node, &raw.request, (raw.x, raw.y), raw.button, &raw.edge)
}

/// A pointer edge on a window (`enter`, `motion`, `leave`, `press`, `release`).
pub(crate) fn on_window_event(rt: &Rc<Runtime>, raw: &TreeSignal) {
    if !matches!(raw.kind.as_str(), "enter" | "motion" | "leave" | "press" | "release") {
        return;
    }
    requests::pointer_edge(rt, &raw.kind);
    focus::on_pointer(rt, raw.node, &raw.kind);
}

/// A key for the node that holds the keyboard while a window is moved or resized. Answers whether the key was used up.
pub(crate) fn on_key(rt: &Rc<Runtime>, raw: &TreeSignal) -> bool {
    reposition::on_key(rt, raw)
}

/// The runtime's turn: the timers that are due, the drag a request started follows the pointer, a maximise, unmaximise, minimise or
/// restore motion takes its next step, and a mode that ends with its window ends.
pub(crate) fn turn(rt: &Rc<Runtime>) {
    reposition::watch(rt);
    focus::turn(rt);
    requests::turn(rt);
    glide::turn(rt);
    tuck::turn(rt);
}

/// The generation ended: the node a keyboard mode holds the keyboard with goes, no window is left resizing, and a maximise,
/// unmaximise, minimise or restore motion it played lands where it was going.
pub(crate) fn end(rt: &Runtime) {
    reposition::end(rt);
    requests::end_generation(rt);
    glide::end(rt);
    tuck::end(rt);
}

/// How long until the policy needs a turn, in milliseconds.
pub(crate) fn wake_in(rt: &Runtime) -> Option<u64> {
    [focus::wake_in(rt), requests::wake_in(rt)].into_iter().flatten().min()
}

/// Whether the runtime has to run every frame for the policy.
pub(crate) fn polls(rt: &Runtime) -> bool {
    reposition::polls(rt) || glide::polls(rt) || tuck::polls(rt)
}

/// A window that is kept above now (`client.keep_above`, `keep_above_rule`): it goes on top of the windows of its workspace, under a
/// fullscreen one.
pub(crate) fn raise_kept_above(cx: &gnoblin_object::server::Cx<'_>, client: u64) -> gnoblin_object::Res<()> {
    let rt = crate::runtime::runtime_of(cx)?;
    if stack::alive(&rt, client) {
        stack::raise(&rt, client);
    }
    Ok(())
}

/// `client.moveWithKeys()` (`resize` false) and `client.resizeWithKeys()`: starts the keyboard mode for the core's `Client` `client`.
/// False for a window the mode does not take (fullscreen, maximised, tiled, gone or not showing) and before `Repositioning` starts.
pub(crate) fn reposition_with_keys(
    cx: &mut gnoblin_object::server::Cx<'_>,
    client: &gnoblin_object::Val,
    resize: bool,
) -> gnoblin_object::Res<gnoblin_object::Val> {
    let member = if resize { "resizeWithKeys" } else { "moveWithKeys" };
    let client = crate::object::client::client_node(cx.ctx(), member, client)?;
    let rt = crate::runtime::runtime_of(cx)?;
    let mode = if resize {
        reposition::MODE_RESIZE
    } else {
        reposition::MODE_MOVE
    };
    reposition::begin(&rt, cx, client, mode).map(gnoblin_object::Val::Bool)
}
