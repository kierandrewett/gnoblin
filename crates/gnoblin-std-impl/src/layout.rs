//! Layouts: what decides where a workspace's windows go.
//!
//! A workspace has one layout and calls it when the workspace changes (`turn.rs` is the driver, after the TypeScript
//! `layout_driver.ts`). Two kinds exist today:
//!
//! - **Floating**, the library's own: a window is placed once when it joins the workspace and is left where the user puts it.
//!   `compute` places nothing; `client_added` does the work (`floating.rs`).
//! - **Foreign**, a layout the plugin implements: a table of C functions and a `user` pointer (`GnoblinStdLayoutVtable`). This is the
//!   path every language's custom layout takes. The Rust SDK adapts its `Layout` trait to it, and the scripting runtimes will do
//!   the same with a closure; the library cannot tell them apart.
//!
//! The library calls a foreign layout only from the layout pass, outside any borrow of its state, so a layout may call back into
//! the library (to ask for another pass, say) without a conflict.
#![allow(unsafe_code)]

use core::ffi::c_void;
use std::cell::RefCell;
use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use gnoblin_core::host::{Host, Rect};
use gnoblin_core_abi::{self as abi, GnoblinDropFn};
use gnoblin_std_abi::{
    GnoblinStdLayoutContext, GnoblinStdLayoutVtable, GnoblinStdPlacement, GnoblinStdRect, GnoblinStdSplit,
    STD_PLACEMENT_BOUNDS, STD_PLACEMENT_HIDDEN, STD_PLACEMENT_OFFSET, STD_PLACEMENT_TILED,
};

use crate::builtin::Builtin;
use crate::error::{Fail, Res};
use crate::floating::{DEFAULT_HEIGHT, DEFAULT_WIDTH, Inset, PlaceMode, apart_from, grow, place_rect, shrink};
use crate::nodes;
use crate::state::{Id, NodeId};
use crate::workspace_objects::plugin_layout::ObjectLayout;

/// Where one client goes, as a layout said it and the library checked it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Placement {
    pub(crate) node: NodeId,
    /// `None` leaves the client where it is.
    pub(crate) bounds: Option<Rect>,
    pub(crate) visible: bool,
    pub(crate) tiled: bool,
    pub(crate) z: f64,
    pub(crate) rotation: [f64; 3],
    pub(crate) scale: [f64; 3],
    /// How far the rectangle moves (or, without bounds, the client's own size centred in the area).
    pub(crate) offset: Option<(f64, f64)>,
}

/// What a layout is told: a copy, so a layout can keep it and nothing it does reaches the workspace.
#[derive(Clone, Debug)]
pub(crate) struct LayoutContext {
    pub(crate) workspace: Id,
    pub(crate) children: Vec<NodeId>,
    pub(crate) area: Rect,
    pub(crate) gap_inner: f64,
    pub(crate) gap_outer: f64,
    pub(crate) focused: Option<NodeId>,
    /// The seat's pointer, for a layout that reads it (`Imp::wants_pointer`).
    pub(crate) pointer: Option<(f64, f64)>,
}

/// A layout the plugin implements: the table of its functions and the closure behind them, freed exactly once.
pub(crate) struct Foreign {
    vtable: GnoblinStdLayoutVtable,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
}

/// What kind of layout a workspace has.
pub(crate) enum Kind {
    Floating {
        mode: PlaceMode,
        step: f64,
        /// The clients this layout placed already.
        placed: RefCell<HashSet<NodeId>>,
    },
    Foreign(Foreign),
    /// A built-in layout of the library's own (`builtin/`).
    Builtin(Builtin),
    /// A layout an object of the plugin implements, reached through the object protocol (`workspace_objects/plugin_layout.rs`).
    Object(ObjectLayout),
}

/// A workspace's layout.
pub(crate) struct LayoutObj {
    pub(crate) kind: Kind,
}

impl Foreign {
    /// A foreign layout over a table the plugin passed and the library has copied. The layout owns `user` from here on.
    pub(crate) fn new(vtable: GnoblinStdLayoutVtable, user: *mut c_void, drop_user: Option<GnoblinDropFn>) -> Foreign {
        Foreign {
            vtable,
            user,
            drop_user,
        }
    }

    fn raw_context(cx: &LayoutContext, sink: *mut c_void) -> (GnoblinStdLayoutContext, &[NodeId]) {
        let raw = GnoblinStdLayoutContext {
            size: size_of::<GnoblinStdLayoutContext>() as u32,
            reserved: 0,
            workspace: cx.workspace,
            children: cx.children.as_ptr(),
            n_children: cx.children.len(),
            area: rect_out(&cx.area),
            gap_inner: cx.gap_inner,
            gap_outer: cx.gap_outer,
            focused: cx.focused.unwrap_or(0),
            sink,
            emit,
        };
        (raw, &cx.children)
    }

    fn compute(&self, cx: &LayoutContext) -> Res<Vec<Placement>> {
        let mut sink = Sink {
            children: cx.children.iter().copied().collect(),
            placements: Vec::new(),
            error: None,
        };
        let (raw, _keep) = Foreign::raw_context(cx, (&raw mut sink).cast());
        let compute = self.vtable.compute;
        // SAFETY: `compute` and `user` are what the plugin gave `workspace_set_layout`; `user` is live until `Drop`. `raw` and the
        // children it points at outlive the call, and `sink` is the one `emit` writes through, live and unaliased for the call.
        let outcome = catch_unwind(AssertUnwindSafe(|| unsafe { compute(self.user, &raw) }));
        match outcome {
            Err(_) => Err(Fail::new(abi::E_PANIC, "the layout's compute panicked")),
            Ok(code) if code != abi::E_OK => Err(Fail::new(
                code,
                sink.error
                    .unwrap_or_else(|| format!("the layout's compute failed with code {code}")),
            )),
            Ok(_) => match sink.error {
                Some(error) => Err(Fail::type_error(error)),
                None => Ok(sink.placements),
            },
        }
    }

    fn hook_client(&self, which: Option<gnoblin_std_abi::GnoblinStdClientHookFn>, cx: &LayoutContext, client: NodeId) {
        let Some(hook) = which else {
            return;
        };
        let (raw, _keep) = Foreign::raw_context(cx, core::ptr::null_mut());
        // SAFETY: as for `compute`; the context's `sink` is null, which a hook never uses (`emit` is for `compute` only).
        let _ = catch_unwind(AssertUnwindSafe(|| unsafe { hook(self.user, &raw, client) }));
    }
}

impl Drop for Foreign {
    fn drop(&mut self) {
        if let Some(drop_user) = self.drop_user.take() {
            // SAFETY: the plugin gave `user` and `drop_user` together; this is the one call, made when the layout goes away.
            let _ = catch_unwind(AssertUnwindSafe(|| unsafe { drop_user(self.user) }));
        }
    }
}

fn rect_out(rect: &Rect) -> GnoblinStdRect {
    GnoblinStdRect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    }
}

fn rect_in(rect: &GnoblinStdRect) -> Rect {
    Rect::new(rect.x, rect.y, rect.width, rect.height)
}

/// What `emit` fills during one `compute`.
struct Sink {
    children: HashSet<NodeId>,
    placements: Vec<Placement>,
    error: Option<String>,
}

/// The sink a layout's `compute` hands its placements to.
unsafe extern "C" fn emit(sink: *mut c_void, placement: *const GnoblinStdPlacement) -> i32 {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `sink` is the `Sink` `compute` made for this call and `placement` is the plugin's own struct, valid for the call;
        // both are null-checked by `as_mut` and `as_ref`.
        let (Some(sink), Some(placement)) = (unsafe { sink.cast::<Sink>().as_mut() }, unsafe { placement.as_ref() })
        else {
            return abi::E_ERR;
        };
        // A struct the caller built against an older layout is shorter: the rest reads as its defaults.
        let known = size_of::<GnoblinStdPlacement>();
        let given = placement.size as usize;
        let value: GnoblinStdPlacement = if given >= known {
            *placement
        } else {
            let mut zeroed = core::mem::MaybeUninit::<GnoblinStdPlacement>::zeroed();
            // SAFETY: `given` bytes of the caller's struct are readable (its own `size`), `zeroed` has room for `known > given`
            // bytes, and every field of the struct is an integer or a float, for which all-zero is valid.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    std::ptr::from_ref(placement).cast::<u8>(),
                    zeroed.as_mut_ptr().cast::<u8>(),
                    given,
                );
                zeroed.assume_init()
            }
        };
        match checked(sink, &value) {
            Ok(placed) => {
                sink.placements.push(placed);
                abi::E_OK
            }
            Err(message) => {
                sink.error.get_or_insert(message);
                abi::E_TYPE
            }
        }
    }));
    outcome.unwrap_or(abi::E_PANIC)
}

fn checked(sink: &Sink, raw: &GnoblinStdPlacement) -> Result<Placement, String> {
    if !sink.children.contains(&raw.node) {
        return Err(format!(
            "placement for node {}, which is not one of the workspace's clients",
            raw.node
        ));
    }
    let numbers = [
        raw.z,
        raw.rotation_x,
        raw.rotation_y,
        raw.rotation_z,
        raw.scale_x,
        raw.scale_y,
        raw.scale_z,
        raw.offset_x,
        raw.offset_y,
    ];
    if numbers.iter().any(|n| !n.is_finite()) {
        return Err(format!(
            "placement for node {}: z, rotation, scale and offset must be finite numbers",
            raw.node
        ));
    }
    let bounds = if raw.flags & STD_PLACEMENT_BOUNDS != 0 {
        let b = &raw.bounds;
        if !(b.x.is_finite() && b.y.is_finite() && b.width.is_finite() && b.height.is_finite()) {
            return Err(format!(
                "placement for node {}: bounds must be finite numbers",
                raw.node
            ));
        }
        if b.width < 0.0 || b.height < 0.0 {
            return Err(format!(
                "placement for node {}: bounds must have a width and a height of at least 0",
                raw.node
            ));
        }
        Some(rect_in(b))
    } else {
        None
    };
    // A scale of zero in the struct reads as the default 1.
    let scale = |value: f64| if value == 0.0 { 1.0 } else { value };
    Ok(Placement {
        node: raw.node,
        bounds,
        visible: raw.flags & STD_PLACEMENT_HIDDEN == 0,
        tiled: raw.flags & STD_PLACEMENT_TILED != 0,
        z: raw.z,
        rotation: [raw.rotation_x, raw.rotation_y, raw.rotation_z],
        scale: [scale(raw.scale_x), scale(raw.scale_y), scale(raw.scale_z)],
        offset: (raw.flags & STD_PLACEMENT_OFFSET != 0).then_some((raw.offset_x, raw.offset_y)),
    })
}

impl LayoutObj {
    /// The library's floating layout.
    pub(crate) fn floating(mode: PlaceMode, step: f64) -> Rc<LayoutObj> {
        Rc::new(LayoutObj {
            kind: Kind::Floating {
                mode,
                step,
                placed: RefCell::new(HashSet::new()),
            },
        })
    }

    /// A layout the plugin implements.
    pub(crate) fn foreign(foreign: Foreign) -> Rc<LayoutObj> {
        Rc::new(LayoutObj {
            kind: Kind::Foreign(foreign),
        })
    }

    /// A built-in layout.
    pub(crate) fn builtin(builtin: Builtin) -> Rc<LayoutObj> {
        Rc::new(LayoutObj {
            kind: Kind::Builtin(builtin),
        })
    }

    /// A layout an object of the plugin implements (the `layout` interface of the object protocol).
    pub(crate) fn object(object: ObjectLayout) -> Rc<LayoutObj> {
        Rc::new(LayoutObj {
            kind: Kind::Object(object),
        })
    }

    /// The built-in layout, if this is one.
    pub(crate) fn as_builtin(&self) -> Option<&Builtin> {
        match &self.kind {
            Kind::Builtin(builtin) => Some(builtin),
            _ => None,
        }
    }

    /// Whether the layout reads the pointer when it computes.
    pub(crate) fn wants_pointer(&self) -> bool {
        self.as_builtin().is_some_and(Builtin::wants_pointer)
    }

    /// A number that changes when one of the layout's own options does: the workspace computes again.
    pub(crate) fn revision(&self) -> u64 {
        match &self.kind {
            Kind::Floating { mode, step, .. } => ((*mode as u64) << 56) ^ step.to_bits(),
            Kind::Foreign(foreign) => match foreign.vtable.revision {
                // SAFETY: `revision` and `user` are the plugin's, live for the layout's life.
                Some(revision) => catch_unwind(AssertUnwindSafe(|| unsafe { revision(foreign.user) })).unwrap_or(0),
                None => 0,
            },
            Kind::Builtin(builtin) => builtin.revision(),
            Kind::Object(object) => object.revision(),
        }
    }

    /// Whether this is the library's floating layout, which places a window once and leaves it where the user puts it.
    pub(crate) fn is_floating(&self) -> bool {
        matches!(self.kind, Kind::Floating { .. })
    }

    /// Whether the layout has a hook for a client leaving, and so hands the keyboard on itself (a strip's columns are not in window
    /// order); without one the library gives the keyboard to the neighbour of a closed window.
    pub(crate) fn handles_removal(&self) -> bool {
        match &self.kind {
            Kind::Floating { .. } => false,
            Kind::Foreign(foreign) => foreign.vtable.client_removed.is_some(),
            Kind::Builtin(builtin) => builtin.hands_focus(),
            Kind::Object(object) => object.handles_removal(),
        }
    }

    /// Where the tiled clients go. A floating layout places nothing here.
    pub(crate) fn compute(&self, cx: &LayoutContext) -> Res<Vec<Placement>> {
        match &self.kind {
            Kind::Floating { .. } => Ok(Vec::new()),
            Kind::Foreign(foreign) => foreign.compute(cx),
            Kind::Builtin(builtin) => Ok(builtin.compute(cx)),
            Kind::Object(object) => object.compute(cx),
        }
    }

    /// A client joined the workspace.
    pub(crate) fn client_added(&self, g: &Host, cx: &LayoutContext, client: NodeId, known: &Known<'_>) {
        match &self.kind {
            Kind::Floating { mode, step, placed } => place_floating(g, cx, client, (*mode, *step), placed, known),
            Kind::Foreign(foreign) => foreign.hook_client(foreign.vtable.client_added, cx, client),
            Kind::Builtin(_) => {}
            Kind::Object(object) => object.client_added(cx, client),
        }
    }

    /// A client left the workspace.
    pub(crate) fn client_removed(&self, cx: &LayoutContext, client: NodeId) -> Option<NodeId> {
        match &self.kind {
            Kind::Foreign(foreign) => {
                foreign.hook_client(foreign.vtable.client_removed, cx, client);
                None
            }
            Kind::Builtin(builtin) => builtin.client_removed(cx, client),
            Kind::Object(object) => {
                object.client_removed(cx, client);
                None
            }
            Kind::Floating { .. } => None,
        }
    }

    /// The workspace's rectangle changed.
    pub(crate) fn area_changed(&self, old: &Rect, new: &Rect) {
        match &self.kind {
            Kind::Foreign(foreign) => {
                if let Some(hook) = foreign.vtable.area_changed {
                    let (old, new) = (rect_out(old), rect_out(new));
                    // SAFETY: `hook` and `user` are the plugin's; the two rectangles are live locals.
                    let _ = catch_unwind(AssertUnwindSafe(|| unsafe { hook(foreign.user, &old, &new) }));
                }
            }
            Kind::Object(object) => object.area_changed(old, new),
            Kind::Floating { .. } | Kind::Builtin(_) => {}
        }
    }

    /// Two clients traded places in the workspace's order. A layout that places by order has nothing to do: its next compute reads
    /// the new order.
    pub(crate) fn clients_swapped(&self, a: NodeId, b: NodeId) {
        match &self.kind {
            Kind::Foreign(foreign) => {
                if let Some(hook) = foreign.vtable.clients_swapped {
                    // SAFETY: `hook` and `user` are the plugin's.
                    let _ = catch_unwind(AssertUnwindSafe(|| unsafe { hook(foreign.user, a, b) }));
                }
            }
            Kind::Builtin(builtin) => builtin.clients_swapped(a, b),
            Kind::Object(object) => object.clients_swapped(a, b),
            Kind::Floating { .. } => {}
        }
    }

    /// The divider a drag that pressed `client` at (`x`, `y`) would move: `None` when the layout has none there. A layout with no
    /// `find_split` has no dividers.
    pub(crate) fn find_split(&self, client: NodeId, x: f64, y: f64) -> Option<GnoblinStdSplit> {
        let foreign = match &self.kind {
            Kind::Foreign(foreign) => foreign,
            Kind::Builtin(builtin) => return builtin.find_split(client, x, y).map(|split| split.to_raw()),
            Kind::Object(object) => return object.find_split(client, x, y),
            Kind::Floating { .. } => return None,
        };
        let find = foreign.vtable.find_split?;
        let mut out = GnoblinStdSplit {
            size: size_of::<GnoblinStdSplit>() as u32,
            flags: 0,
            token: 0,
            axis: 0,
            direction: 1,
            span: 0.0,
            min: 0.0,
            max: 0.0,
            ratio: 0.0,
            cross_axis: 0,
            cross_direction: 1,
            cross_span: 0.0,
            cross_min: 0.0,
            cross_max: 0.0,
            cross_ratio: 0.0,
        };
        // SAFETY: `find` and `user` are the plugin's, live for the layout's life; `out` is a live local of the size it says.
        let found = catch_unwind(AssertUnwindSafe(|| unsafe {
            find(foreign.user, client, x, y, &mut out)
        }))
        .ok()?;
        (found == 1).then_some(out)
    }

    /// Moves the dividers of the drag `token`.
    pub(crate) fn set_split(&self, token: u64, ratio: f64, cross_ratio: f64) {
        match &self.kind {
            Kind::Builtin(builtin) => builtin.set_split(token, ratio, (!cross_ratio.is_nan()).then_some(cross_ratio)),
            Kind::Object(object) => object.set_split(token, ratio, cross_ratio),
            Kind::Foreign(foreign) => {
                if let Some(hook) = foreign.vtable.set_split {
                    // SAFETY: `hook` and `user` are the plugin's.
                    let _ = catch_unwind(AssertUnwindSafe(|| unsafe {
                        hook(foreign.user, token, ratio, cross_ratio)
                    }));
                }
            }
            Kind::Floating { .. } => {}
        }
    }

    /// Puts the dividers of the drag `token` back as they were.
    pub(crate) fn reset_split(&self, token: u64) {
        match &self.kind {
            Kind::Builtin(builtin) => builtin.reset_split(token),
            Kind::Object(object) => object.reset_split(token),
            Kind::Foreign(foreign) => {
                if let Some(hook) = foreign.vtable.reset_split {
                    // SAFETY: `hook` and `user` are the plugin's.
                    let _ = catch_unwind(AssertUnwindSafe(|| unsafe { hook(foreign.user, token) }));
                }
            }
            Kind::Floating { .. } => {}
        }
    }
}

/// What the library knows of the clients of a pass that a layout's `client_added` reads.
pub(crate) struct Known<'a> {
    /// The room each client's frame takes round its content.
    pub insets: &'a std::collections::HashMap<NodeId, Inset>,
    /// The clients the plugin gave floating bounds: the floating layout leaves them where they are.
    pub floated: &'a HashSet<NodeId>,
    /// Where the clients whose toplevel mapped again floated when it unmapped ([`crate::state::ClientRec::returns_to`]).
    pub returning: &'a std::collections::HashMap<NodeId, (f64, f64)>,
}

/// The floating layout's `onClientAdded`: places a newly added client once, unless this layout placed it already.
fn place_floating(
    g: &Host,
    cx: &LayoutContext,
    client: NodeId,
    (mode, step): (PlaceMode, f64),
    placed: &RefCell<HashSet<NodeId>>,
    known: &Known<'_>,
) {
    let Known {
        insets,
        floated,
        returning,
    } = *known;
    // A window that came from a tiled layout is floating now, placed or not.
    if nodes::flag(g, client, "tiled") {
        nodes::write_flag(g, client, "tiled", false);
    }
    if floated.contains(&client) || placed.borrow().contains(&client) {
        return;
    }
    // Until the plugin writes the size, the properties hold what the client committed.
    let own = nodes::rect_of(g, client);
    // A toplevel that maps again goes back where it floated, with the size it committed now, kept inside the work area at the top
    // and left (a bar may have come since). Its workspace is the one on the output that place overlaps.
    if let Some(&(x, y)) = returning.get(&client) {
        let inset = insets.get(&client).copied().unwrap_or_default();
        let mut frame = grow(&Rect::new(x, y, own.width, own.height), &inset);
        if crate::floating::intersects(&frame, &cx.area) {
            frame.x = frame.x.max(cx.area.x);
            frame.y = frame.y.max(cx.area.y);
            nodes::write_rect_all(g, client, &shrink(&frame, &inset));
            placed.borrow_mut().insert(client);
            return;
        }
    }
    let width = if own.width > 0.0 { own.width } else { DEFAULT_WIDTH };
    let height = if own.height > 0.0 { own.height } else { DEFAULT_HEIGHT };
    // A window is placed as a frame: the content with the room its frame takes on each side.
    let inset = insets.get(&client).copied().unwrap_or_default();
    let occupied: Vec<Rect> = cx
        .children
        .iter()
        .filter(|other| **other != client && nodes::visible(g, **other))
        .map(|other| {
            grow(
                &nodes::rect_of(g, *other),
                &insets.get(other).copied().unwrap_or_default(),
            )
        })
        .collect();
    let room = grow(&Rect::new(0.0, 0.0, width, height), &inset);
    let spot = place_rect(mode, room.width, room.height, &cx.area, &occupied, step);
    let frame = apart_from(&spot, &occupied, &cx.area, step);
    nodes::write_rect_all(g, client, &shrink(&frame, &inset));
    placed.borrow_mut().insert(client);
}
