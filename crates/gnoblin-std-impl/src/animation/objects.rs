//! The class of `transition.toml`: staging the writes of a transition, committing them as timed writes, and controlling and
//! reporting the transition that results.
//!
//! `data/js/gnoblin-std/transition/` is the reference. The members only translate their arguments: the transaction (`transaction.rs`)
//! begins, commits, aborts and rolls back, as it does for the table's `transition_*` functions. What the object protocol adds is the
//! `rollback`: the shell's own callback, held for as long as the transition is being staged, and called when the transition is aborted
//! or fails, after the library has put back what it holds that the callback may have changed.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gnoblin_core_abi::{self as abi, GnoblinCtx};
use gnoblin_object::server::{Builder, Cx};
use gnoblin_object::{Callable, ErrorCode, Fail, Obj, Res, Val};
use gnoblin_std_abi as sabi;

use super::easing::Easing;
use super::staging::Prop;
use super::transaction::{self, DEFAULT_AUTOPLAY, DEFAULT_DELAY_MS, DEFAULT_DURATION_MS, DEFAULT_EASING, Options};
use crate::object::record::{edit, enumeration, field, flag_field, look, number_field, record};
use crate::object::with_lib;
use crate::state::{Id, State, Std};
use crate::table::quiet_of;
use crate::turn::schedule;

thread_local! {
    /// The object that stands for each transition a shell was given, to tell when it ends.
    static HANDLES: RefCell<HashMap<(GnoblinCtx, Id), Obj>> = RefCell::new(HashMap::new());
}

/// The generation `ctx` retired: the entries of its transitions that never settled go (a retired generation runs no turn to announce them).
pub(crate) fn retired(ctx: GnoblinCtx) {
    HANDLES.with(|handles| handles.borrow_mut().retain(|(owner, _), _| *owner != ctx));
}

/// How many entries `HANDLES` keeps for the generation `ctx`.
#[cfg(feature = "testing")]
pub(crate) fn kept_for(ctx: GnoblinCtx) -> usize {
    HANDLES.with(|handles| handles.borrow().keys().filter(|(owner, _)| *owner == ctx).count())
}

/// What a transition was when the library last said.
#[derive(Clone, Copy)]
struct Info {
    state: u32,
    duration_ms: f64,
    progress: f64,
    paused: bool,
    reversed: bool,
}

/// What a `transition` object holds.
struct TransitionRef {
    ctx: GnoblinCtx,
    id: Id,
    /// What the library last said it was: the library forgets a transition a while after it ends.
    last: Cell<Option<Info>>,
    /// How it ended, when the turn has told this object.
    ended: Cell<Option<bool>>,
}

impl TransitionRef {
    /// What the transition is now, or what it was when it ended and the library forgot it.
    fn info(&self) -> Res<Info> {
        match look(self.ctx, |st| st.transition_info(self.id)) {
            Ok(raw) => {
                let info = Info {
                    state: raw.state,
                    duration_ms: raw.duration_ms,
                    progress: raw.progress,
                    paused: raw.paused != 0,
                    reversed: raw.reversed != 0,
                };
                self.last.set(Some(info));
                Ok(info)
            }
            Err(fail) if fail.code == abi::E_STALE => {
                let mut info = self.last.get().ok_or(fail)?;
                if let Some(cancelled) = self.ended.get() {
                    info.state = if cancelled {
                        sabi::STD_TRANSITION_CANCELLED
                    } else {
                        sabi::STD_TRANSITION_FINISHED
                    };
                }
                Ok(info)
            }
            Err(fail) => Err(fail),
        }
    }

    /// How the transition ended, when it has.
    fn outcome(&self) -> Option<bool> {
        let info = self.info().ok()?;
        match info.state {
            sabi::STD_TRANSITION_CANCELLED => Some(true),
            sabi::STD_TRANSITION_FINISHED => Some(false),
            _ => None,
        }
    }
}

/// The object that stands for the transition `id`, made for the shell.
fn transition_val(cx: &mut Cx<'_>, id: Id) -> Res<Val> {
    let ctx = cx.ctx();
    let obj = cx.spawn(
        "transition",
        TransitionRef {
            ctx,
            id,
            last: Cell::new(None),
            ended: Cell::new(None),
        },
    )?;
    HANDLES.with(|handles| handles.borrow_mut().insert((ctx, id), obj));
    cx.handout(obj)
}

/// Tells the objects of the transitions that settled that they did, from the next turn.
pub(crate) fn announce(ctx: GnoblinCtx, settled: Vec<(Id, bool)>) {
    for (id, cancelled) in settled {
        let Some(obj) = HANDLES.with(|handles| handles.borrow_mut().remove(&(ctx, id))) else {
            continue;
        };
        let _ = with_lib(|lib| {
            lib.with_cx(ctx, obj, |cx| {
                let _ = cx.with_state(obj, |held: &mut TransitionRef| held.ended.set(Some(cancelled)));
                cx.emit("finished", vec![Val::Bool(cancelled)]);
            })
        });
    }
}

// ---- values ---------------------------------------------------------------------------------------------------------------------

/// The places of `easing`, counted from one, are the ABI's numbers from zero.
fn easing_of(value: &Val) -> Res<(u32, Easing)> {
    let wire = value.enum_value()?.wrapping_sub(1);
    let easing = Easing::from_abi(wire).ok_or_else(|| Fail::type_error("not a value of `easing`"))?;
    Ok((wire, easing))
}

/// The options a `transition_options` record says, as the library's checks take them: a record or nothing, left out as the defaults.
fn options_raw(value: &Val) -> Res<sabi::GnoblinStdTransitionOptions> {
    let none: &[Val] = &[];
    let fields = if value.is_none() { none } else { value.record()? };
    let easing = match field(fields, 1) {
        Some(easing) => easing_of(easing)?.0,
        None => DEFAULT_EASING,
    };
    Ok(sabi::GnoblinStdTransitionOptions {
        autoplay: u32::from(flag_field(fields, 3, DEFAULT_AUTOPLAY)?),
        delay_ms: number_field(fields, 2, DEFAULT_DELAY_MS)?,
        ..transaction::options(number_field(fields, 0, DEFAULT_DURATION_MS)?, easing)
    })
}

/// The value of a property a `transition_value` record gives: exactly one of its fields.
fn prop_of(value: &Val) -> Res<Prop> {
    let fields = value.record()?;
    let given: Vec<usize> = (0..5).filter(|at| field(fields, *at).is_some()).collect();
    let [at] = given[..] else {
        return Err(Fail::type_error(
            "a transition value holds exactly one of `number`, `flag`, `text`, `triple` and `node`",
        ));
    };
    let held = &fields[at];
    Ok(match at {
        0 => Prop::Number(held.double()?),
        1 => Prop::Bool(held.bool()?),
        2 => Prop::Text(held.text()?.to_owned()),
        3 => {
            let parts = held.list()?;
            let [x, y, z] = parts else {
                return Err(Fail::type_error("a `triple` is three numbers"));
            };
            Prop::Triple([x.double()?, y.double()?, z.double()?])
        }
        _ => Prop::Node(held.uint()?),
    })
}

/// A property's value as a `transition_value` record: every field is left out for a node that has no such property.
fn value_of(prop: Option<&Prop>) -> Val {
    let mut fields = vec![Val::None; 5];
    match prop {
        Some(Prop::Number(number)) => fields[0] = Val::Double(*number),
        Some(Prop::Bool(flag)) => fields[1] = Val::Bool(*flag),
        Some(Prop::Text(text)) => fields[2] = Val::Text(text.clone()),
        Some(Prop::Triple(parts)) => fields[3] = Val::List(parts.iter().map(|part| Val::Double(*part)).collect()),
        Some(Prop::Node(node)) => fields[4] = Val::Uint(*node),
        None => {}
    }
    record(fields)
}

// ---- staging --------------------------------------------------------------------------------------------------------------------

/// The generation's library, which the transaction runs over.
fn std_of(ctx: GnoblinCtx) -> Res<Rc<Std>> {
    quiet_of(ctx).map_err(Fail::from)
}

/// Starts staging, holding `rollback` for as long as it lasts.
fn begin(ctx: GnoblinCtx, options: &Val, rollback: Option<Rc<dyn Callable>>) -> Res<()> {
    let raw = options_raw(options)?;
    let std = std_of(ctx)?;
    let begun = transaction::begin(&std, &raw, rollback);
    schedule(&std);
    begun.map_err(Fail::from)
}

/// Ends staging and starts the transition; a transition that fails was rolled back.
fn commit(cx: &mut Cx<'_>) -> Res<Val> {
    let id = transaction::commit(&std_of(cx.ctx())?)?;
    transition_val(cx, id)
}

/// Runs `work` once, and commits what it staged: the function `transition.request`, and the root's `requestTransition` that the library
/// adds to the core's `gnoblin`. The root's call runs `work` inside it, and `work` may read the library's other members of that object
/// (`gnoblin.workspaces`) because the object's class holds no state (`augment.rs`): the server borrows nothing of it for the length of
/// the call.
pub(crate) fn request(cx: &mut Cx<'_>, args: &[Val]) -> Res<Val> {
    let work = Rc::clone(args[0].closure()?);
    let rollback = (!args[2].is_none()).then(|| args[2].closure().cloned()).transpose()?;
    let raw = options_raw(&args[1])?;
    let std = std_of(cx.ctx())?;
    let id = transaction::run(&std, &raw, rollback, || work.call(0, &[]).map(drop))?;
    transition_val(cx, id)
}

fn control(h: &TransitionRef, op: u32, value: f64) -> Res<Val> {
    edit(h.ctx, |st: &mut State| st.transition_control(h.id, op, value))?;
    Ok(Val::None)
}

/// A transition as the options and the property of a timed write give it: the one `animate` makes.
fn animate(cx: &mut Cx<'_>, args: &[Val]) -> Res<Val> {
    let node = args[0].uint()?;
    let key = args[1].text()?.to_owned();
    let prop = prop_of(&args[2])?;
    let raw = options_raw(&args[3])?;
    let options = Options::check(&raw, "gnoblin.transition").map_err(Fail::from)?;
    let made = edit(cx.ctx(), |st| st.transition_animate(node, &key, prop, &options))?;
    match made {
        Some(id) => transition_val(cx, id),
        None => Ok(Val::None),
    }
}

/// Implements the class of the transition module.
pub(crate) fn register(builder: &mut Builder) {
    let _ = builder
        .class::<TransitionRef>("transition")
        .ctor(|_, _| {
            Err(Fail::refused(
                ErrorCode::InvalidState,
                "a transition is the one a commit made: stage its writes with `begin` or `request`, and `commit`",
            ))
        })
        .get("id", |h, _| Ok(Val::Uint(h.id)))
        .get("duration", |h, _| Ok(Val::Double(h.info()?.duration_ms)))
        .get("state", |h, _| Ok(enumeration(h.info()?.state + 1)))
        .get("running", |h, _| {
            Ok(Val::Bool(h.info()?.state == sabi::STD_TRANSITION_RUNNING))
        })
        .get("paused", |h, _| Ok(Val::Bool(h.info()?.paused)))
        .get("reversed", |h, _| Ok(Val::Bool(h.info()?.reversed)))
        .get("progress", |h, _| Ok(Val::Double(h.info()?.progress)))
        .set("progress", |h, _, value| {
            control(h, sabi::STD_CONTROL_SEEK, value.double()?).map(drop)
        })
        .method("play", |h, _, _| control(h, sabi::STD_CONTROL_PLAY, 0.0))
        .method("pause", |h, _, _| control(h, sabi::STD_CONTROL_PAUSE, 0.0))
        .method("reverse", |h, _, _| control(h, sabi::STD_CONTROL_REVERSE, 0.0))
        .method("cancel", |h, _, _| control(h, sabi::STD_CONTROL_CANCEL, 0.0))
        .replay("finished", |cx| {
            let me = cx.me();
            cx.with_state(me, |h: &mut TransitionRef| h.outcome())
                .ok()
                .flatten()
                .map_or_else(Vec::new, |cancelled| vec![vec![Val::Bool(cancelled)]])
        })
        .function("begin", |cx, args| {
            let rollback = (!args[1].is_none()).then(|| args[1].closure().cloned()).transpose()?;
            begin(cx.ctx(), &args[0], rollback)?;
            Ok(Val::None)
        })
        .function("set", |cx, args| {
            let node = args[0].uint()?;
            let key = args[1].text()?.to_owned();
            let prop = prop_of(&args[2])?;
            edit(cx.ctx(), |st| st.transition_set(node, &key, prop))?;
            Ok(Val::None)
        })
        .function("peek", |cx, args| {
            let node = args[0].uint()?;
            let key = args[1].text()?.to_owned();
            look(cx.ctx(), |st| Ok(value_of(st.transition_get(node, &key).as_ref())))
        })
        .function("release", |cx, args| {
            let node = args[0].uint()?;
            let key = args[1].text()?.to_owned();
            edit(cx.ctx(), |st| {
                st.transition_release(node, &key);
                Ok(())
            })?;
            Ok(Val::None)
        })
        .function("commit", |cx, _| commit(cx))
        .function("abort", |cx, _| {
            transaction::abort(&std_of(cx.ctx())?);
            Ok(Val::None)
        })
        .function("request", request)
        .function("animate", animate)
        .function("sample", |_, args| {
            let (_, easing) = easing_of(&args[0])?;
            Ok(Val::Double(easing.sample(args[1].double()?)))
        });
}
