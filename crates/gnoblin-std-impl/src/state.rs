//! What the library keeps for one plugin generation, and how a plugin's callbacks are reached.
//!
//! A generation that calls `open` gets one [`Std`], kept in its record (`generation/`), which is keyed by the core's context handle: a
//! plugin has one thread, and everything here runs on it. The [`State`] inside is the object model of the desktop: the clients, outputs and
//! workspaces, the collections over them, the desks that say which output shows which workspace, and the notices that are waiting
//! to be told to the plugin's listeners.
//!
//! ## The rule about callbacks
//!
//! The library never runs a plugin callback while it holds a borrow of its state and never inside a table call. A change queues a
//! [`Notice`]; [`Std::drain`] delivers the queue, outside any borrow, at the end of a callback the library itself received from the
//! core and at the start of the next turn (the posted pass in `turn.rs`). A plugin's listener may therefore call any table function.
#![allow(unsafe_code)]

use core::ffi::c_void;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use gnoblin_core::host::{Host, Rect};
use gnoblin_core_abi::{GnoblinCtx, GnoblinDropFn, GnoblinStr};
use gnoblin_std_abi::{GnoblinStdEvent, GnoblinStdEventFn, GnoblinStdRect};

use crate::collection::Coll;
use crate::desks::{Desk, Policy, Slide};
use crate::error::{Fail, Res};
use crate::layout::LayoutObj;
use crate::plugin_state::ClientProps;
use crate::turn::PlacementWrite;
use crate::workspace::Workspace;
use gnoblin_object::ErrorCode;

/// A library-made id: a workspace, a collection or a registration. Never zero, never reused in the process.
pub(crate) type Id = u64;

/// A node of the compositor's tree, by id.
pub(crate) type NodeId = u64;

thread_local! {
    static NEXT_ID: Cell<u64> = const { Cell::new(0) };
}

/// The next id.
pub(crate) fn next_id() -> Id {
    NEXT_ID.with(|next| {
        let id = next.get() + 1;
        next.set(id);
        id
    })
}

/// What the library knows about one window: where it is, what the plugin says about it ([`ClientProps`]), what the layout pass wrote
/// to it ([`PlacementWrite`]) and the bookkeeping of a dialog that follows its parent (`parent`, `last_pos`, `centred`).
///
/// The dialog bookkeeping is neither the plugin's record nor the pass's: a plugin never reads or writes it, a reload does not carry it,
/// and the pass never looks at it. It is read and written by `events.rs` (a dialog follows its parent, focus goes back to it) and
/// `workspace.rs` (a dialog is centred once), the code that owns the rule, so it stays here with the window's membership.
#[derive(Debug, Default)]
pub(crate) struct ClientRec {
    /// The window was in the tree when the plugin opened the library: a layout is not offered it as an arrival.
    pub(crate) preexisting: bool,
    /// The workspace the client is on.
    pub(crate) workspace: Option<Id>,
    /// What the plugin says about the client and the library keeps for it.
    pub(crate) state: ClientProps,
    /// What the last layout pass wrote to the window's rectangle and whether it took.
    pub(crate) writes: PlacementWrite,
    /// The client was offered to a layout as an arrival, so leaving the workspace is told to the layout.
    pub(crate) offered: bool,
    /// A dialog that was centred in its parent already.
    pub(crate) centred: bool,
    /// What this library last wrote to the window's `visible`: a client it has not hidden is shown.
    pub(crate) written_visible: Option<bool>,
    /// Whether the last placement wanted the client shown.
    pub(crate) shown_by_layout: Option<bool>,
    /// The window this one is a dialog of, as last read: the window is gone from reads when it closes, and its parent gets the
    /// keyboard back.
    pub(crate) parent: Option<NodeId>,
    /// Where the window was when it last changed, so a dialog follows its parent by the distance it moved.
    pub(crate) last_pos: (f64, f64),
    /// The edges a pointer resize holds where it put them, until the client has drawn its size.
    pub(crate) anchor: Option<ResizeAnchor>,
    /// When the window last took the keyboard, as a count of the times any window took it (`State::focus_count`); 0 when it never has.
    /// Showing a workspace gives the keyboard to its window with the highest.
    pub(crate) focused_at: u64,
    /// The window's `toplevel_id`, read when it arrived: the node has left the tree by the time its close is heard.
    pub(crate) toplevel_id: String,
    /// Whether the window is an X11 client's, read when it arrived: an X11 window's id is used again by another window.
    pub(crate) xwayland: bool,
    /// Where the toplevel floated when it last unmapped ([`State::remembered`]): the floating layout places it there again.
    pub(crate) returns_to: Option<(f64, f64)>,
}

/// How many toplevels [`State::remembered`] keeps a place for. The tree tells an unmap and a close apart in no way (each takes the
/// window's node away), so a place is kept for every floating window that leaves, and the oldest goes first.
pub(crate) const REMEMBERED_PLACES: usize = 64;

/// The edges a pointer resize holds: the right edge when the drag moves the left one, the bottom edge when it moves the top one.
///
/// A resize writes the window's corner with its size, and the compositor keeps the corner when the client draws another size than the
/// one it was given (a terminal rounds its size to whole character cells): the held edges would move by what the client took off. When
/// the client's width or height comes, the window is moved so the held edge stays where the drag put it (gnoblin-06sn).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ResizeAnchor {
    /// Where the right edge stays, when the drag moves the left one.
    pub(crate) right: Option<f64>,
    /// Where the bottom edge stays, when the drag moves the top one.
    pub(crate) bottom: Option<f64>,
    /// The corner last written. A window somebody else moved since is not held any more.
    pub(crate) at: (f64, f64),
    /// The drag is over: each edge is held once more, for the size the client draws for the last step, and then let go.
    pub(crate) ended: bool,
    /// The widths and heights the drag asked for last, newest first: a client that draws one of them draws what it is asked.
    pub(crate) asked: [(f64, f64); ASKED_KEPT],
    /// The size the client drew last (the window node's `committed_size`), once it is known.
    pub(crate) drawn: Option<(f64, f64)>,
    /// The client drew a size the drag never asked for: it draws its own (a terminal's whole character cells), so each step holds the
    /// edges from what it drew last and the window does not move while the pointer stays within one cell.
    pub(crate) steps: bool,
}

/// How many of the sizes a resize asked for [`ResizeAnchor`] keeps.
pub(crate) const ASKED_KEPT: usize = 8;

/// A change that is waiting to be told to the plugin's listeners.
#[derive(Debug, Clone)]
pub(crate) struct Notice {
    /// One of the `STD_EVENT_*` kinds.
    pub(crate) kind: u32,
    /// The member the notice is about.
    pub(crate) member: u64,
    /// The collections that hold the member: a listener of one of them hears the notice.
    pub(crate) holders: Vec<Id>,
    /// A listener of exactly this registration hears it (a replay), and nobody else.
    pub(crate) only: Option<Id>,
    pub(crate) text: String,
    pub(crate) flag: u32,
    /// For the notices of the object protocol: the output a workspace was shown on or hidden from.
    pub(crate) output: NodeId,
    pub(crate) rect: Rect,
}

impl Notice {
    pub(crate) fn new(kind: u32, member: u64, holders: Vec<Id>) -> Notice {
        Notice {
            kind,
            member,
            holders,
            only: None,
            text: String::new(),
            flag: 0,
            output: 0,
            rect: Rect::default(),
        }
    }
}

/// A listener the plugin registered: its callback and the closure behind `user`, freed exactly once when the last reference goes.
pub(crate) struct RegData {
    /// The generation that registered it: when the model is shared by several plugins, it goes when that generation retires.
    pub(crate) owner: GnoblinCtx,
    pub(crate) coll: Id,
    pub(crate) event: u32,
    cb: GnoblinStdEventFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
}

impl RegData {
    pub(crate) fn new(
        owner: GnoblinCtx,
        coll: Id,
        event: u32,
        cb: GnoblinStdEventFn,
        user: *mut c_void,
        drop_user: Option<GnoblinDropFn>,
    ) -> RegData {
        RegData {
            owner,
            coll,
            event,
            cb,
            user,
            drop_user,
        }
    }

    /// Calls the plugin's listener with `event`. A panic is contained: the plugin's trampoline catches its own, and this catches
    /// whatever else would unwind through the library.
    fn call(&self, event: &GnoblinStdEvent) {
        // SAFETY: `cb` and `user` are what the plugin passed to `collection_listen`; the library adopted `user` and frees it only
        // in `drop`, after the last reference to this registration, so it is live for the call. The callback runs on the plugin
        // thread, the one this code runs on.
        let _ = catch_unwind(AssertUnwindSafe(|| unsafe { (self.cb)(self.user, event) }));
    }
}

impl Drop for RegData {
    fn drop(&mut self) {
        if let Some(drop_user) = self.drop_user.take() {
            // SAFETY: the plugin gave `user` and its `drop_user` together; this is the one call, made when the last reference to
            // the registration is gone, so nothing can use `user` after it.
            let _ = catch_unwind(AssertUnwindSafe(|| unsafe { drop_user(self.user) }));
        }
    }
}

/// Counters, for `stats`.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Counters {
    pub(crate) layout_passes: u64,
    pub(crate) computes: u64,
}

/// The object model of one generation.
pub(crate) struct State {
    pub(crate) g: Host,
    pub(crate) ctx: GnoblinCtx,
    /// The first turn has run: windows that waited get a workspace and a layout starts placing arrivals.
    pub(crate) opened: bool,
    /// The plugin made the library its desktop (`open`): the default workspace, the adoption of windows and the window policy are
    /// the library's. Until it does, the library only holds what animation, styles and the scene need.
    pub(crate) desktop: bool,
    /// Where the windows were and what each output showed in the generation this one replaces, until the desktop begins: a reload
    /// hands it over (`workspace/carry.rs`) and it is applied once the workspaces of this generation exist.
    pub(crate) carried: Option<crate::workspace::carry::Places>,
    /// Every window, in the order it appeared.
    pub(crate) clients: Vec<NodeId>,
    pub(crate) rec: HashMap<NodeId, ClientRec>,
    /// Every connected output, in the order it appeared.
    pub(crate) outputs: Vec<NodeId>,
    /// The output profiles and the displays, and what reconciles them with the outputs (`displays.rs`).
    pub(crate) disp: crate::displays::Displays,
    /// What each plugin reserved along the edges of each output (`desks.reserve`), kept apart; their sum is the screen's `reserve`.
    pub(crate) reserves: crate::reservations::Reservations,
    /// The added workspaces, in order.
    pub(crate) workspaces: Vec<Id>,
    pub(crate) ws: HashMap<Id, Workspace>,
    pub(crate) colls: HashMap<Id, Coll>,
    /// The root collections: clients, outputs, workspaces.
    pub(crate) roots: [Id; 3],
    pub(crate) desks: Vec<Desk>,
    pub(crate) regs: HashMap<Id, Rc<RegData>>,
    pub(crate) notices: Vec<Notice>,
    /// Layouts that were replaced: dropped outside any borrow, because dropping one runs the plugin's `drop_user`.
    pub(crate) graveyard: Vec<Rc<LayoutObj>>,
    pub(crate) slides: Vec<Slide>,
    /// Workspaces whose windows stay drawn until a slide away from them ends.
    pub(crate) holding: HashMap<Id, u32>,
    /// Where each window a slide is carrying off its output rests: its `x` before that slide moved it a screen's width away. The
    /// slide's end, a slide that brings it back, or a move to another workspace gives it that place again.
    pub(crate) slide_rest: HashMap<NodeId, f64>,
    /// Where each floating toplevel that left the tree last floated, by its `toplevel_id`, oldest first, at most
    /// [`REMEMBERED_PLACES`]: a client that maps the same toplevel again (a window it hid, a dialog it shows again) gets it back
    /// where the user left it. xdg-shell leaves that place to the compositor; only the origin is kept, never the size or a state.
    pub(crate) remembered: VecDeque<(String, (f64, f64))>,
    pub(crate) policy: Policy,
    /// The window management settings a plugin gave (`focus_policy.settings`, `window_state.edge_tiling` and the rest): one value that
    /// every plugin's policy and titlebar reads.
    pub(crate) wm: crate::policy::WmSettings,
    /// The window that last had the keyboard, kept while no window has it, until another window takes it.
    pub(crate) last_focus: Option<NodeId>,
    /// How many times a window took the keyboard: the clock of `ClientRec::focused_at`.
    pub(crate) focus_count: u64,
    /// The keyboard the last `show_workspace` moved: from the window it left on a workspace no output shows any more, to the window it
    /// gave it to (none when the shown workspace has no window). While nothing else has taken the keyboard, that window coming to the
    /// shown workspace (a sticky window another plugin moves after the show) takes it back.
    pub(crate) show_handoff: Option<(NodeId, Option<NodeId>)>,
    /// The id of the workspace this library last wrote to the seat's `active_workspace`, which the compositor serves to a client of
    /// `ext-workspace-v1` (`desks.rs`, `State::publish_active_workspace`).
    pub(crate) active_written: Option<String>,
    /// The `id:name` items this library last wrote to the seat's `desktop_workspaces`, the workspace list the compositor serves to a client
    /// of `ext-workspace-v1` (`desks.rs`, `State::publish_active_workspace`).
    pub(crate) list_written: Option<Vec<String>>,
    /// The `connector:id` items this library last wrote to the seat's `shown_workspaces`, which workspace each output shows, which
    /// the compositor publishes as each `gnoblin.workspace` object's `output` (`desks.rs`, `State::publish_active_workspace`).
    pub(crate) shown_written: Option<Vec<String>>,
    /// A plugin uses the workspace classes (`gnoblin.workspaces`): only then does the library write `active_workspace`. A plugin that
    /// drives workspaces through the std table (the oracle's fixtures run one) leaves the seat's property alone.
    pub(crate) publish_active: bool,
    pub(crate) counters: Counters,
    /// The pass wrote a placement: the compositor's answer to the transaction that carries it is awaited.
    pub(crate) placements_written: bool,
    /// The windows whose written rectangle has not been seen held since: the placement waits for the compositor's answer, or the
    /// window's geometry changed after it. Only these are read for a lost write (`relay_lost_writes`), in the order of their ids.
    pub(crate) unverified: BTreeSet<NodeId>,
    /// A pass read staged values (`turn::settle`): the next one reads every window of every workspace.
    pub(crate) scan_all: bool,
    /// The workspaces whose last pass read the windows that cover them (the fullscreen and maximised ones) other than it had noted them.
    /// What it read may be a write the compositor has not answered, which the tree shows until then and forgets with no event when the
    /// compositor refuses it or drops it after the gate's resends: the pass that follows the compositor's answer reads these workspaces
    /// again (`turn::reread_when_answered`).
    pub(crate) cover_unconfirmed: BTreeSet<Id>,
    /// Some window's `geometry_pending` is set: the next turn tells the listeners (`flush_geometry`).
    pub(crate) geometry_waiting: bool,
    /// A layout's compute failed in a pass: a transition that is committing fails with it, and nothing it staged is sent.
    pub(crate) compute_failed: Option<String>,
    /// The transition engine: staged writes, tracks and what owns them.
    pub(crate) anim: crate::animation::engine::AnimState,
    /// Styles: what each scope sets and what was applied to each client.
    pub(crate) styles: crate::style::cascade::StyleState,
    /// The scene nodes the plugin made.
    pub(crate) scene: crate::scene::SceneState,
    /// The session's colour scheme as a style query names it: `dark` while the appearance prefers dark, else `light`. It is `light` until
    /// the first selection that names `scheme` makes the library follow the appearance (`follow_scheme`).
    pub(crate) scheme: &'static str,
    /// The library follows the appearance: a selection named `scheme`, and the core's listener for it is made.
    pub(crate) scheme_followed: bool,
}

/// One generation's library state and the flags that decide what runs when.
pub(crate) struct Std {
    pub(crate) st: RefCell<State>,
    /// The pointer and gesture bindings, their claims and the drags in flight (`bindings/`). Kept apart from the state: a binding's
    /// callback runs while a drag is being routed, and the state must be free for it.
    pub(crate) router: RefCell<crate::bindings::BindingRouter>,
    /// The generation's transaction (`animation::transaction`), the same one its state's engine holds. Kept apart from the state: a
    /// pass reads and writes through it while the state is borrowed.
    pub(crate) stage: Rc<crate::animation::transaction::TransitionStage>,
    /// A turn is posted and has not run.
    pub(crate) scheduled: Cell<bool>,
    /// Notices are being delivered.
    draining: Cell<bool>,
}

impl Std {
    pub(crate) fn new(state: State) -> Std {
        Std {
            stage: Rc::clone(state.anim.stage()),
            st: RefCell::new(state),
            router: RefCell::new(crate::bindings::BindingRouter::default()),
            scheduled: Cell::new(false),
            draining: Cell::new(false),
        }
    }

    /// The generation's handle on the core.
    pub(crate) fn g(&self) -> Host {
        self.st.borrow().g.clone()
    }

    /// Tells the plugin's listeners what is queued, in order, until nothing is left. Runs outside any borrow of the state; a
    /// listener that changes something queues more, which this delivers too. Delivery is not re-entrant: a call made from inside
    /// a listener leaves its notices for the loop that is running.
    pub(crate) fn drain(&self) {
        if self.draining.replace(true) {
            return;
        }
        loop {
            let (notices, graveyard) = {
                let mut st = self.st.borrow_mut();
                (std::mem::take(&mut st.notices), std::mem::take(&mut st.graveyard))
            };
            let had_graveyard = !graveyard.is_empty();
            // Dropping a replaced layout runs the plugin's `drop_user`, which may queue more notices: look again.
            drop(graveyard);
            if notices.is_empty() && !had_graveyard {
                break;
            }
            // A generation that began to keep the windows' `Client`s while the state was borrowed takes them before it is told anything.
            crate::object::client::sync(self);
            for notice in notices {
                self.deliver(&notice);
                crate::workspace_objects::announce(self, &notice);
                crate::display_objects::announce(self, &notice);
            }
        }
        self.draining.set(false);
    }

    /// Calls every listener that hears `notice`.
    fn deliver(&self, notice: &Notice) {
        let heard: Vec<(Id, Rc<RegData>)> = {
            let st = self.st.borrow();
            let mut heard: Vec<(Id, Rc<RegData>)> = st
                .regs
                .iter()
                .filter(|(id, reg)| match notice.only {
                    Some(only) => only == **id,
                    None => reg.event == notice.kind && notice.holders.contains(&reg.coll),
                })
                .map(|(id, reg)| (*id, Rc::clone(reg)))
                .collect();
            heard.sort_by_key(|(id, _)| *id);
            heard
        };
        for (id, reg) in heard {
            // A listener an earlier listener removed hears nothing.
            if !self.st.borrow().regs.contains_key(&id) {
                continue;
            }
            let text = notice.text.as_bytes();
            let event = GnoblinStdEvent {
                size: size_of::<GnoblinStdEvent>() as u32,
                kind: notice.kind,
                flag: notice.flag,
                reserved: 0,
                collection: reg.coll,
                member: notice.member,
                text: GnoblinStr {
                    ptr: if text.is_empty() {
                        core::ptr::null()
                    } else {
                        text.as_ptr()
                    },
                    len: text.len(),
                },
                rect: GnoblinStdRect {
                    x: notice.rect.x,
                    y: notice.rect.y,
                    width: notice.rect.width,
                    height: notice.rect.height,
                },
            };
            reg.call(&event);
            if notice.kind == gnoblin_std_abi::STD_EVENT_TRANSITION_FINISHED {
                // A transition ends once: the listener has heard it and goes.
                let removed = self.st.borrow_mut().regs.remove(&id);
                drop(removed);
            }
        }
    }
}

/// The library state of the generation `ctx`.
///
/// # Errors
///
/// The generation retired (`E_RETIRED`), or never opened the library (`E_STALE`).
pub(crate) fn lookup(ctx: GnoblinCtx) -> Res<Rc<Std>> {
    crate::generation::model_of(ctx)?.ok_or_else(|| {
        Fail::stale("libgnoblin-std is not open for this generation: call `open` first")
            .with_code(ErrorCode::InvalidState)
    })
}

/// The library state of the generation `ctx` for the functions that need no desktop (animation, styles, the scene): it is made, with
/// no desktop, when the generation has none yet. A plugin that keeps its own workspaces calls only these, so the library must not
/// become a second window manager beside it (its default workspace, its adoption of windows, the window policy it registers).
///
/// # Errors
///
/// The generation retired (`E_RETIRED`), or the core refuses the library's attach.
pub(crate) fn lookup_quiet(ctx: GnoblinCtx) -> Res<Rc<Std>> {
    match crate::generation::model_of(ctx)? {
        Some(std) => Ok(std),
        None => crate::events::open_model(ctx),
    }
}

/// The state of `ctx` if it is open, without an error.
pub(crate) fn find(ctx: GnoblinCtx) -> Option<Rc<Std>> {
    crate::generation::model_of(ctx).ok().flatten()
}

/// The library state that owns registration `reg`.
pub(crate) fn owner_of(reg: Id) -> Option<Rc<Std>> {
    crate::generation::models()
        .into_iter()
        .find(|std| std.st.borrow().regs.contains_key(&reg) || std.router.borrow().has(reg))
}
