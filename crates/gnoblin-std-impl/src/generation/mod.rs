//! What the library keeps for one generation of a plugin, and the one order in which it ends.
//!
//! A generation is one load of a plugin: one `GnoblinCtx`. Everything the library keeps for it lives in its [`GenerationRecord`], in
//! one thread-local map keyed by the ctx: the object model ([`Std`]), the one object of each library id a plugin was given
//! ([`Identities`] and the typed maps beside it), the core's clients and outputs the library holds, and the parts that keep state of
//! their own (the runtime, the scene, the built-in layouts).
//!
//! The record is made on the first touch ([`of`]), which registers the generation's one shutdown hook with the core. The hook owns a
//! guard (`guard.rs`): when the hook runs (the generation was replaced or stopped) the generation retires and hands what it kept to its
//! successors; when the core drops the hook unrun (the generation was staged and thrown away) the guard retires it without hand-over.
//! Exactly one of the two runs, once, so nothing of a dead generation stays in the library for the life of the thread.
//!
//! [`GenerationRecord::end`] is the retire order, written once:
//!
//! 1. the transition the generation left staging is closed (`RetireStep::Stage`);
//! 2. what it hands on is collected: where the windows are, what each output shows and what the library kept about each window, the
//!    rectangles it goes back to included (`RetireStep::Collect`);
//! 3. the styles it left go to the successors, or come off the windows when none is open, and the rest is handed on
//!    (`RetireStep::HandOver`);
//! 4. the parts end: the runtime, the scene, the built-in layouts
//!    (`RetireStep::Parts`);
//! 5. each binding's `drop_user` runs while the plugin's code is mapped, the identity maps empty, and the object `Library` retires the ctx
//!    (`RetireStep::Objects`);
//! 6. the model lets go of the compositor and runs the `drop_user` of each listener, workspace and replaced layout
//!    (`RetireStep::Model`);
//! 7. the record goes and the ctx is marked retired (`RetireStep::Mark`).
//!
//! An abandoned generation runs steps 1 and 4 to 7: it never served, so it hands nothing on. From the start of step 1 the table path
//! refuses the generation with `E_RETIRED`.

mod guard;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use gnoblin_core_abi::{self as abi, GnoblinCtx};
use gnoblin_object::Obj;
use gnoblin_std_abi::GnoblinStdBuiltin;

use crate::displays::Hid;
use crate::error::{Fail, Res};
use crate::layout::{Kind as LayoutKind, LayoutObj};
use crate::object::client::HeldClients;
use crate::runtime::Runtime;
use crate::scene::registry::SceneWorld;
use crate::state::{Id, NodeId, RegData, State, Std};
use crate::style::objects::SelectionChain;
use crate::workspace::Workspace;

thread_local! {
    /// The record of each generation of this thread that touched the library and has not retired: every plugin runs on the one plugin
    /// host thread, and a test may run several generations in turn.
    static GENERATIONS: RefCell<HashMap<GnoblinCtx, Rc<GenerationRecord>>> = RefCell::new(HashMap::new());
    /// The generations that retired. Ctx values are never reused, so a retired one is refused for the life of the thread.
    static RETIRED: RefCell<HashSet<GnoblinCtx>> = RefCell::new(HashSet::new());
    /// The plugin host's own generation on this thread (`gnoblin_std_init`), which never retires: when there is one, every other
    /// generation of the thread shares its object model, so windows, outputs and workspaces outlive each plugin.
    static HOST: Cell<Option<GnoblinCtx>> = const { Cell::new(None) };
}

/// Makes `ctx` the host's generation of this thread: its object model is the one every other generation of the thread uses.
pub(crate) fn set_host(ctx: GnoblinCtx) {
    HOST.with(|host| host.set(Some(ctx)));
}

/// The host's generation whose model `ctx` shares, when this thread has one and `ctx` is another generation.
pub(crate) fn host_for(ctx: GnoblinCtx) -> Option<GnoblinCtx> {
    HOST.with(Cell::get).filter(|host| *host != ctx)
}

/// The host's model, for a generation that shares it.
fn shared(ctx: GnoblinCtx) -> Option<Rc<Std>> {
    find(host_for(ctx)?)?.model()
}

/// The classes a plugin is given one object of per library id: asking for the same id again gives the one object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    /// A transition, until it settles.
    Transition,
    /// A scope of style.
    Style,
    /// A workspace.
    Workspace,
    /// A collection of clients.
    Collection,
    /// The list of workspaces (key 0).
    WorkspaceList,
    /// An output profile.
    Profile,
    /// A display.
    Display,
    /// A viewport.
    Viewport,
    /// The display manager (key 0).
    DisplayManager,
    /// A window state service, one for each the plugin made (a key of its own): each is told of the moves of windows.
    WindowState,
    /// The root list `displays` (key 0).
    DisplayList,
    /// The root list `output_profiles` (key 0).
    ProfileList,
}

/// The one object of each library id, by class: the one "one object per id" map of a generation.
#[derive(Default)]
pub(crate) struct Identities {
    held: RefCell<HashMap<(Kind, u64), Obj>>,
}

impl Identities {
    /// The object of `key`, if the plugin was given one.
    pub(crate) fn get(&self, kind: Kind, key: u64) -> Option<Obj> {
        self.held.borrow().get(&(kind, key)).copied()
    }

    /// Records that `obj` is the object of `key`.
    pub(crate) fn insert(&self, kind: Kind, key: u64, obj: Obj) {
        self.held.borrow_mut().insert((kind, key), obj);
    }

    /// Forgets the object of `key`, and gives it.
    pub(crate) fn remove(&self, kind: Kind, key: u64) -> Option<Obj> {
        self.held.borrow_mut().remove(&(kind, key))
    }

    /// Every object of `kind` that is kept, in the order of their keys.
    pub(crate) fn all(&self, kind: Kind) -> Vec<Obj> {
        let mut found: Vec<(u64, Obj)> = self
            .held
            .borrow()
            .iter()
            .filter(|((one, _), _)| *one == kind)
            .map(|((_, key), obj)| (*key, *obj))
            .collect();
        found.sort_by_key(|(key, _)| *key);
        found.into_iter().map(|(_, obj)| obj).collect()
    }

    /// How many objects of `kind` are kept.
    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn count(&self, kind: Kind) -> usize {
        self.held.borrow().keys().filter(|(one, _)| *one == kind).count()
    }

    fn clear(&self) {
        let held = std::mem::take(&mut *self.held.borrow_mut());
        drop(held);
    }
}

/// Everything the library keeps for one generation.
pub(crate) struct GenerationRecord {
    ctx: GnoblinCtx,
    /// The object model, once the generation opened it (`events::open_model`).
    model: RefCell<Option<Rc<Std>>>,
    /// The generation is retiring: its record is still there for the parts that end, and the table path refuses it.
    retiring: Cell<bool>,
    /// The one object of each library id.
    pub(crate) objects: Identities,
    /// The style of each core collection a plugin asked for one of: the chain of selections it was made by and the style, so the same
    /// collection gives the same scope.
    pub(crate) collection_styles: RefCell<HashMap<Obj, (SelectionChain, Id)>>,
    /// The object of each layout a plugin was given or made, by the layout's address, with a weak reference to check that the address
    /// still names that layout.
    pub(crate) layouts: RefCell<HashMap<usize, (Weak<LayoutObj>, Obj)>>,
    /// The foreign layouts (a table of the plugin's functions) made through the table: each calls this generation's code.
    foreign: RefCell<Vec<Weak<LayoutObj>>>,
    /// The outputs each display presented when its object was last told, to tell when they change.
    pub(crate) told: RefCell<HashMap<Hid, Vec<NodeId>>>,
    /// The core's clients and outputs the library holds.
    pub(crate) clients: RefCell<HeldClients>,
    /// The built-in layouts made through the table.
    pub(crate) builtins: RefCell<HashMap<GnoblinStdBuiltin, Rc<LayoutObj>>>,
    /// The runtime, once made.
    pub(crate) runtime: RefCell<Option<Rc<Runtime>>>,
    /// The scene, once made.
    pub(crate) scene: RefCell<Option<Rc<SceneWorld>>>,
}

/// The steps of [`GenerationRecord::end`], in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RetireStep {
    Stage,
    Collect,
    HandOver,
    Parts,
    Objects,
    Model,
    Mark,
}

#[cfg(test)]
thread_local! {
    /// The steps each retirement reached, for the test of their order.
    static STEPS: RefCell<Vec<(GnoblinCtx, RetireStep)>> = const { RefCell::new(Vec::new()) };
}

/// The retirement of `ctx` reached `step`.
fn reached(ctx: GnoblinCtx, step: RetireStep) {
    #[cfg(test)]
    STEPS.with(|steps| steps.borrow_mut().push((ctx, step)));
    #[cfg(not(test))]
    let _ = (ctx, step);
}

/// The failure of a call on a generation that retired.
fn retired_fail() -> Fail {
    Fail::new(abi::E_RETIRED, "the generation has retired; its std objects are gone")
}

/// The record of `ctx`, made on the first touch: making it registers the generation's one shutdown hook with the core.
///
/// # Errors
///
/// The generation is retiring (`E_RETIRED`), or the core refuses the hook (the generation retired, or this is not its plugin host thread).
pub(crate) fn of(ctx: GnoblinCtx) -> Res<Rc<GenerationRecord>> {
    if let Some(generation) = find(ctx) {
        if generation.retiring.get() {
            return Err(retired_fail());
        }
        return Ok(generation);
    }
    let g = gnoblin_core::private::gnoblin_for(ctx)?;
    guard::on_retire(&g, move || retire(ctx, true), move || retire(ctx, false)).map(drop)?;
    let generation = Rc::new(GenerationRecord::new(ctx));
    GENERATIONS.with(|all| all.borrow_mut().insert(ctx, Rc::clone(&generation)));
    Ok(generation)
}

/// The record of `ctx`, if it has one: a retiring generation's too, for the parts that end with it.
pub(crate) fn find(ctx: GnoblinCtx) -> Option<Rc<GenerationRecord>> {
    GENERATIONS.with(|all| all.borrow().get(&ctx).cloned())
}

/// The object model of `ctx`: `None` when the generation never opened it.
///
/// # Errors
///
/// The generation retired or is retiring (`E_RETIRED`).
pub(crate) fn model_of(ctx: GnoblinCtx) -> Res<Option<Rc<Std>>> {
    match find(ctx) {
        Some(generation) if !generation.retiring.get() => Ok(generation.model().or_else(|| shared(ctx))),
        Some(_) => Err(retired_fail()),
        None if RETIRED.with(|retired| retired.borrow().contains(&ctx)) => Err(retired_fail()),
        None => Ok(shared(ctx)),
    }
}

/// The object model of every generation that opened it and has not begun to retire.
pub(crate) fn models() -> Vec<Rc<Std>> {
    let all: Vec<Rc<GenerationRecord>> = GENERATIONS.with(|all| all.borrow().values().cloned().collect());
    all.into_iter().filter_map(|generation| generation.model()).collect()
}

/// The object of `key` that `ctx` was given.
pub(crate) fn held(ctx: GnoblinCtx, kind: Kind, key: u64) -> Option<Obj> {
    find(ctx)?.objects.get(kind, key)
}

/// The live generations of the thread whose object model is `std` (their own, or the plugin host's they share), in ctx order: each
/// holds its own objects for the library's one state, so a signal of that state is told in each of them.
pub(crate) fn sharing(std: &Std) -> Vec<Rc<GenerationRecord>> {
    let all: Vec<Rc<GenerationRecord>> = GENERATIONS.with(|all| all.borrow().values().cloned().collect());
    let mut found: Vec<Rc<GenerationRecord>> = all
        .into_iter()
        .filter(|generation| !generation.retiring.get())
        .filter(|generation| {
            generation
                .model()
                .or_else(|| shared(generation.ctx))
                .is_some_and(|model| std::ptr::eq(&*model, std))
        })
        .collect();
    found.sort_by_key(|generation| generation.ctx);
    found
}

/// Records that `obj` is the object of `key` for `ctx`. A generation that is retiring keeps nothing.
pub(crate) fn hold(ctx: GnoblinCtx, kind: Kind, key: u64, obj: Obj) {
    if let Ok(generation) = of(ctx) {
        generation.objects.insert(kind, key, obj);
        // What tells of windows (a workspace, a collection of clients) is told with the `Client` of each, which the core hands out only
        // while the window is open: the generation keeps them from now on.
        if matches!(kind, Kind::Workspace | Kind::Collection | Kind::WindowState) {
            crate::object::client::track(ctx);
        }
    }
}

/// Forgets the object of `key` for `ctx`, and gives it.
pub(crate) fn release(ctx: GnoblinCtx, kind: Kind, key: u64) -> Option<Obj> {
    find(ctx)?.objects.remove(kind, key)
}

/// Records that `ctx` made the foreign layout `layout`: it calls the generation's code, so it leaves every workspace when the
/// generation retires.
pub(crate) fn made_foreign(ctx: GnoblinCtx, layout: &Rc<LayoutObj>) {
    if let Ok(generation) = of(ctx) {
        let mut foreign = generation.foreign.borrow_mut();
        foreign.retain(|made| made.strong_count() > 0);
        foreign.push(Rc::downgrade(layout));
    }
}

/// The generation `ctx` retires: `served` when its shutdown hooks ran (it was replaced or stopped), not when it was thrown away unserved.
fn retire(ctx: GnoblinCtx, served: bool) {
    // The host's context retires only when its session ends: no later generation of the thread shares it.
    HOST.with(|host| {
        if host.get() == Some(ctx) {
            host.set(None);
        }
    });
    let Some(generation) = find(ctx) else {
        return;
    };
    if generation.retiring.replace(true) {
        return;
    }
    generation.end(served);
    reached(ctx, RetireStep::Mark);
    let gone = GENERATIONS.with(|all| all.borrow_mut().remove(&ctx));
    RETIRED.with(|retired| retired.borrow_mut().insert(ctx));
    drop(gone);
}

impl GenerationRecord {
    fn new(ctx: GnoblinCtx) -> GenerationRecord {
        GenerationRecord {
            ctx,
            model: RefCell::new(None),
            retiring: Cell::new(false),
            objects: Identities::default(),
            collection_styles: RefCell::new(HashMap::new()),
            layouts: RefCell::new(HashMap::new()),
            foreign: RefCell::new(Vec::new()),
            told: RefCell::new(HashMap::new()),
            clients: RefCell::new(HeldClients::default()),
            builtins: RefCell::new(HashMap::new()),
            runtime: RefCell::new(None),
            scene: RefCell::new(None),
        }
    }

    /// The generation's ctx.
    pub(crate) fn ctx(&self) -> GnoblinCtx {
        self.ctx
    }

    /// The object model, if the generation opened it.
    pub(crate) fn model(&self) -> Option<Rc<Std>> {
        self.model.borrow().clone()
    }

    /// Sets the object model: the one `open_model` made, or `None` when its `open` failed (the generation is still live).
    pub(crate) fn set_model(&self, model: Option<Rc<Std>>) {
        let old = self.model.replace(model);
        drop(old);
    }

    /// The runtime, if the generation has one.
    pub(crate) fn runtime(&self) -> Option<Rc<Runtime>> {
        self.runtime.borrow().clone()
    }

    /// Ends what the library keeps for the generation, in the retire order of this module's documentation. `served`: its shutdown hooks
    /// ran, so it hands on what it kept.
    fn end(&self, served: bool) {
        let ctx = self.ctx;
        let model = self.model.borrow_mut().take();

        // 1. A transition the generation left staging is closed first, and what the library held before it is what is handed on.
        reached(ctx, RetireStep::Stage);
        if let Some(std) = &model {
            crate::animation::transaction::retired(std);
        }

        if served {
            // 2. What goes to the generations still open. A reload runs the new generation's `init` before the old one's hooks run, so
            //    the successors are the generations open now.
            reached(ctx, RetireStep::Collect);
            let successors = models();
            let handed = model.as_ref().and_then(|std| crate::workspace::carry::collect(std));

            // 3. The windows this generation styled are the next one's to restyle, or come clean now when none is open; then the
            //    windows' workspaces, what each output shows and what the library kept about each window go to the next generation by
            //    workspace id.
            reached(ctx, RetireStep::HandOver);
            if let Some(std) = &model
                && std.st.borrow_mut().retire_styles(!successors.is_empty())
            {
                for next in &successors {
                    crate::turn::schedule(next);
                }
            }
            if let Some(handed) = handed {
                crate::workspace::carry::give(&handed, &successors);
            }
        }

        // 4. The parts.
        reached(ctx, RetireStep::Parts);
        if let Some(rt) = self.runtime() {
            crate::runtime::end(&rt);
            self.runtime.replace(None);
        }
        if let Some(scene) = self.scene.borrow().clone() {
            crate::scene::registry::end(&scene, served);
        }
        self.scene.replace(None);
        let builtins = std::mem::take(&mut *self.builtins.borrow_mut());
        drop(builtins);

        // 5. Each binding's `drop_user` runs while the plugin's code is still mapped; then the identities, and the objects.
        reached(ctx, RetireStep::Objects);
        if let Some(std) = &model {
            crate::bindings::retire(std);
        } else if let Some(std) = shared(ctx) {
            // A plugin's generation over the host's model: its drag and gesture bindings and its listeners go, and the model, its
            // windows and workspaces stay.
            crate::bindings::retire_owner(&std, ctx);
            self.retire_layouts(&std);
            let mine: Vec<Rc<RegData>> = {
                let mut st = std.st.borrow_mut();
                let ids: Vec<Id> = st
                    .regs
                    .iter()
                    .filter(|(_, reg)| reg.owner == ctx)
                    .map(|(id, _)| *id)
                    .collect();
                ids.into_iter().filter_map(|id| st.regs.remove(&id)).collect()
            };
            drop(mine);
            // The room its frames took round the windows goes with it: nothing the plugin set outlives it, whatever its own
            // retirement managed to write.
            if std.st.borrow_mut().drop_insets_of(ctx) {
                crate::turn::schedule(&std);
            }
            // So does the room its bars reserved along the outputs' edges: the strips go back to the outputs now.
            std.st.borrow_mut().drop_reserves_of(ctx);
        }
        self.objects.clear();
        let styles = std::mem::take(&mut *self.collection_styles.borrow_mut());
        let layouts = std::mem::take(&mut *self.layouts.borrow_mut());
        let told = std::mem::take(&mut *self.told.borrow_mut());
        let clients = std::mem::take(&mut *self.clients.borrow_mut());
        drop((styles, layouts, told, clients));
        crate::object::with_lib(|lib| lib.retire(ctx));

        // 6. The model: the generation ends its hold on the compositor (the `tween` nodes of the transitions still running go), and each
        //    drop runs the plugin's `drop_user` for a listener, a workspace or a layout while the plugin's code is still mapped.
        reached(ctx, RetireStep::Model);
        if let Some(std) = model {
            let (regs, workspaces, graveyard) = {
                let mut st = std.st.borrow_mut();
                st.anim_release();
                st.notices.clear();
                let regs: Vec<Rc<RegData>> = st.regs.drain().map(|(_, reg)| reg).collect();
                let workspaces: Vec<Workspace> = st.ws.drain().map(|(_, workspace)| workspace).collect();
                let graveyard: Vec<Rc<LayoutObj>> = std::mem::take(&mut st.graveyard);
                (regs, workspaces, graveyard)
            };
            drop(regs);
            drop(workspaces);
            drop(graveyard);
        }
    }

    /// The layouts of a plugin's generation over the host's model: the ones that call its code (a foreign table, or an object of its
    /// own through the object protocol) leave every workspace, which falls back to the default layout, and a replaced one waiting
    /// in the graveyard goes now. They are dropped here, while the plugin's code is still mapped to run their `drop_user`; a
    /// layout of the library's own (floating, built-in) runs no plugin code and stays where the plugin put it.
    fn retire_layouts(&self, std: &Rc<Std>) {
        let mut made: Vec<Rc<LayoutObj>> = self.foreign.borrow().iter().filter_map(Weak::upgrade).collect();
        made.extend(
            self.layouts
                .borrow()
                .values()
                .filter_map(|(layout, _)| layout.upgrade())
                .filter(|layout| matches!(layout.kind, LayoutKind::Object(_))),
        );
        if made.is_empty() {
            return;
        }
        let is_made = |layout: &Rc<LayoutObj>| made.iter().any(|one| Rc::ptr_eq(one, layout));
        let fallen: Vec<Rc<LayoutObj>> = {
            let mut st = std.st.borrow_mut();
            let on: Vec<Id> = st
                .ws
                .iter()
                .filter(|(_, workspace)| is_made(workspace.layout()))
                .map(|(id, _)| *id)
                .collect();
            for workspace in on {
                // The workspace is in the map just read, so this cannot fail; its old layout goes to the graveyard.
                let _ = st.set_layout(workspace, State::default_layout());
            }
            let (fallen, kept) = std::mem::take(&mut st.graveyard)
                .into_iter()
                .partition(|layout| is_made(layout));
            st.graveyard = kept;
            fallen
        };
        crate::turn::schedule(std);
        drop(fallen);
        drop(made);
    }
}

/// What the library keeps for `ctx`, by the name of each part: every count is zero once the generation retired.
#[cfg(any(test, feature = "testing"))]
pub(crate) fn kept_for(ctx: GnoblinCtx) -> Vec<(&'static str, usize)> {
    let generation = find(ctx);
    let count = |kind: Kind| generation.as_ref().map_or(0, |one| one.objects.count(kind));
    let some = |part: fn(&GenerationRecord) -> bool| usize::from(generation.as_deref().is_some_and(part));
    vec![
        ("generation", usize::from(generation.is_some())),
        ("state", some(|one| one.model.borrow().is_some())),
        ("objects", crate::object::with_lib(|lib| lib.live_objects(ctx))),
        ("style objects", count(Kind::Style)),
        (
            "collection styles",
            generation
                .as_ref()
                .map_or(0, |one| one.collection_styles.borrow().len()),
        ),
        ("transition handles", count(Kind::Transition)),
        (
            "workspace objects",
            count(Kind::Workspace) + count(Kind::Collection) + count(Kind::WorkspaceList),
        ),
        (
            "display objects",
            count(Kind::Profile)
                + count(Kind::Display)
                + count(Kind::Viewport)
                + count(Kind::DisplayManager)
                + count(Kind::DisplayList)
                + count(Kind::ProfileList),
        ),
        (
            "layout objects",
            generation.as_ref().map_or(0, |one| one.layouts.borrow().len()),
        ),
        (
            "reservations",
            shared(ctx).map_or(0, |std| std.st.borrow().reserves.held_by(ctx)),
        ),
        ("clients held", some(|one| !one.clients.borrow().is_empty())),
        ("scene", some(|one| one.scene.borrow().is_some())),
        ("runtime", some(|one| one.runtime.borrow().is_some())),
        (
            "standalone layouts",
            generation.as_ref().map_or(0, |one| one.builtins.borrow().len()),
        ),
    ]
}
