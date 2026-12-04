//! `idle`: run code when the session has had no input for a set time, and hold the session awake.
//!
//! The compositor publishes how long the session has been idle (`idle_ms`) and how many holds keep it awake (`inhibitors`) as one object
//! of its `gnoblin` namespace, and `inhibit` and `uninhibit` are its methods. The owner connection ([`crate::verbs`]) keeps the object's
//! properties and says when one changed. A watch is a threshold over that reading and nothing else, so it behaves like the compositor's
//! own idle notifications: an inhibitor delays `idle` as it delays a screen blank, and one that appears while the session is idle resumes
//! it. Nothing is told inside a call: a watch's signals come from the turn after the reading that moved it. A watch's state is decided
//! in the call that makes it, so `is_idle` is true when `watch` returns for a session that is idle already, and its first `idle` is told
//! from the next turn, to the listeners the script added to the handle after the call.
//!
//! The compositor records a hold by name and the connection that made it, so a generation that ends gives every hold back, and a
//! connection that is lost has lost them already: the holds are no holds and the watches are active again.

use gnoblin_core_abi::{self as abi, GnoblinCtx};
use gnoblin_model::{Fields, Value};
use gnoblin_object::server::{Builder, Cx};
use gnoblin_object::{ErrorCode, Fail, Obj, Res, Val};

use super::glue::{self, PerGeneration};
use super::listener;
use crate::events::{OwnerNotice, PluginEvent};

/// The longest idle time a watch may ask for: a day.
const MAX_IDLE_MS: f64 = 86_400_000.0;
/// How many live watches one generation may have.
const MAX_WATCHES: usize = 256;

/// One watch.
struct IdleWatchState {
    id: String,
    ms: f64,
    /// Whether the session has been idle for `ms` with no hold: what `is_idle` reads.
    idle: bool,
    /// Whether the listeners were told `idle` for the idle stretch the watch is in. A watch made while the session is idle is idle at
    /// once and is told from the next turn, so for the length of the call it is idle and not told.
    told: bool,
    alive: bool,
}

impl IdleWatchState {
    /// Moves the watch to `idle`, and says what that tells its listeners. A stretch that was never told as idle is not told as over.
    fn settle(&mut self, idle: bool) -> Option<&'static str> {
        if !self.alive || idle == self.idle {
            return None;
        }
        self.idle = idle;
        if idle {
            self.told = true;
            Some("idle")
        } else if std::mem::take(&mut self.told) {
            Some("resume")
        } else {
            None
        }
    }

    /// Takes the `idle` that is due: the watch is idle and its listeners have not been told so yet.
    fn take_idle_due(&mut self) -> bool {
        let due = self.alive && self.idle && !self.told;
        self.told |= due;
        due
    }
}

/// One hold on the session's idle state.
struct Hold {
    holder: String,
    alive: bool,
}

/// What the service keeps for a generation.
#[derive(Default)]
struct IdleTable {
    service: Obj,
    hooked: bool,
    /// The last reading: milliseconds idle, and how many holds.
    reading: Option<(u64, u64)>,
    /// The connection ended and nothing has been read since.
    lost: bool,
    /// The live watches, oldest first.
    watches: Vec<Obj>,
    /// The live holds: the object and the name each is held under.
    holds: Vec<(Obj, String)>,
    /// The calls of holds and of holds given back that the compositor has not answered yet. The connection stays open until it answered
    /// every one ([`close_unused`]): a hold given back reaches the compositor before the connection goes, and no call waits for an
    /// answer that a closed connection can no longer bring.
    answers: usize,
    count: u64,
    /// Whether the missing or lost connection was said already.
    reported: bool,
}

thread_local! {
    static IDLE: PerGeneration<IdleTable> = PerGeneration::new();
}

/// The last reading the table holds, or what the owner connection says now.
fn reading_now(ctx: GnoblinCtx) -> Option<(u64, u64)> {
    let (held, lost) = IDLE.with(|idle| idle.with(ctx, |table| (table.reading, table.lost)));
    if lost { None } else { held.or_else(reading_of_link) }
}

/// What the compositor said, from the owner connection.
fn reading_of_link() -> Option<(u64, u64)> {
    let uint = |name: &str| match glue::owner_property("idle", name)? {
        Value::Uint(value) => Some(value),
        Value::Int(value) => u64::try_from(value).ok(),
        _ => None,
    };
    Some((uint("idle_ms")?, uint("inhibitors")?))
}

/// Whether an event is one the service listens for: the idle object's readings, and the end of the connection or of the object.
fn is_idle_event(event: &PluginEvent) -> bool {
    match event {
        PluginEvent::Owner(OwnerNotice::Lost(_) | OwnerNotice::IdleGone(_)) => true,
        PluginEvent::Owner(OwnerNotice::Property { class, .. }) => class == "idle",
        _ => false,
    }
}

/// Gives the owner connection back when the generation has no watch and no hold left and no call of its own waits for an answer, unless
/// something else (the session service, a plugin of its own) uses it. The next watch or hold opens a new one, and reads nothing from this
/// one's last reading.
fn close_unused(ctx: GnoblinCtx) {
    let unused = IDLE.with(|idle| {
        idle.with(ctx, |table| {
            let unused = table.watches.is_empty() && table.holds.is_empty() && table.answers == 0;
            if unused {
                table.reading = None;
            }
            unused
        })
    });
    if unused {
        crate::session::with(crate::session::Session::close_idle_verbs);
    }
}

/// Calls `method` (`inhibit`, `uninhibit`) of the compositor's idle object for `holder`, and counts the call until the compositor answers
/// it or the connection ends ([`IdleTable::answers`]). `refused` runs with the code of a refusal.
///
/// # Errors
///
/// The call could not go out; nothing is counted.
fn send(
    ctx: GnoblinCtx,
    what: &'static str,
    method: &str,
    holder: &str,
    refused: impl Fn(&str) + Send + Sync + 'static,
) -> Res<()> {
    let mut args = Fields::new();
    args.insert("holder".to_owned(), Value::Text(holder.to_owned()));
    // Counted before the call, so an answer told inside it finds the count to take back; a call that never went out is not counted.
    IDLE.with(|idle| idle.with(ctx, |table| table.answers += 1));
    let sent = glue::owner_call(ctx, what, "idle", method, args, move |outcome| {
        // A generation that ended has no table, and nothing of it to close.
        let counted = IDLE.with(|idle| idle.peek(ctx, |_| ()).is_some());
        if !counted {
            return;
        }
        IDLE.with(|idle| idle.with(ctx, |table| table.answers = table.answers.saturating_sub(1)));
        if let Err(code) = outcome {
            refused(&code);
        }
        close_unused(ctx);
    });
    if sent.is_err() {
        IDLE.with(|idle| idle.with(ctx, |table| table.answers = table.answers.saturating_sub(1)));
    }
    sent
}

/// Opens the owner connection and listens for what it says, once for the generation. Says once when there is none.
fn connect(cx: &Cx<'_>) -> bool {
    let ctx = cx.ctx();
    let service = cx.me();
    let opened = crate::session::with(|session| session.verbs_for_idle().map(|_| ()));
    if let Err((_, why)) = opened {
        let first = IDLE.with(|idle| {
            idle.with(ctx, |table| {
                let first = !table.reported;
                table.reported = true;
                first
            })
        });
        if first {
            cx.log(
                abi::LOG_WARN,
                &format!("gnoblin.idle: the plugin has no idle connection, so watches never fire and holds are not recorded: {why}"),
            );
        }
        return false;
    }
    let fresh = IDLE.with(|idle| {
        idle.with(ctx, |table| {
            let fresh = !table.hooked;
            table.hooked = true;
            fresh
        })
    });
    if fresh {
        let heard = glue::hear(ctx, "idle readings", is_idle_event, move |event| {
            let event = event.clone();
            let _ = crate::object::run_in(ctx, service, |cx| match event {
                PluginEvent::Owner(OwnerNotice::Lost(why) | OwnerNotice::IdleGone(why)) => lost(cx, &why),
                _ => deliver(cx),
            });
        });
        if let Err(fail) = heard {
            cx.log(abi::LOG_WARN, &format!("gnoblin.idle: {fail}"));
            return false;
        }
    }
    true
}

/// Whether `reading` has the session idle for `ms` with nothing holding it awake, or `None` without a reading.
///
/// The holds this generation made count even when the reading does not have them yet: a hold is sent to the compositor and is in the
/// next reading, and a watch made after it in the same script must not hear the session go idle in between (and resume a turn later).
/// A hold the compositor has counted is in the reading too, so the larger of the two is the number of holds.
fn reads_idle(ctx: GnoblinCtx, ms: f64, reading: Option<(u64, u64)>) -> Option<bool> {
    let (idle_ms, counted) = reading?;
    let own = IDLE.with(|idle| idle.with(ctx, |table| table.holds.len())) as u64;
    Some(counted.max(own) == 0 && idle_ms as f64 >= ms)
}

/// Tells the listeners of `watch` the signal `name`, from the next turn.
fn tell(cx: &Cx<'_>, watch: Obj, name: &str) {
    let me = cx.object_value(watch);
    cx.emit_on(watch, name, vec![me]);
}

/// Moves a watch to what the reading says, and tells it when that changed what the listeners were told.
fn evaluate(cx: &Cx<'_>, watch: Obj, reading: Option<(u64, u64)>) {
    let told = cx
        .with_state::<IdleWatchState, _>(watch, |state| {
            reads_idle(cx.ctx(), state.ms, reading).and_then(|idle| state.settle(idle))
        })
        .ok()
        .flatten();
    if let Some(name) = told {
        tell(cx, watch, name);
    }
}

/// What the compositor says now, for the turn that tells a new watch: the owner connection may hold a reading that its event has not
/// brought to the library yet.
fn reading_newest(ctx: GnoblinCtx) -> Option<(u64, u64)> {
    let lost = IDLE.with(|idle| idle.with(ctx, |table| table.lost));
    if lost {
        None
    } else {
        reading_of_link().or_else(|| reading_now(ctx))
    }
}

/// Tells the first `idle` of a watch that was made while the session was idle, from the turn after the call. The script has added its
/// listeners by then. The session may have turned active since, or a hold been made: the watch looks at the newest reading first, and
/// one that is no longer idle tells nothing, neither `idle` nor `resume`. An `idle` the reading told in the meantime is not told again.
fn announce(cx: &Cx<'_>, watch: Obj) {
    evaluate(cx, watch, reading_newest(cx.ctx()));
    let due = cx
        .with_state::<IdleWatchState, _>(watch, IdleWatchState::take_idle_due)
        .unwrap_or(false);
    if due {
        tell(cx, watch, "idle");
    }
}

/// What the compositor said arrived: every watch looks at it.
fn deliver(cx: &Cx<'_>) {
    let ctx = cx.ctx();
    let Some(reading) = reading_of_link() else {
        return;
    };
    let watches = IDLE.with(|idle| {
        idle.with(ctx, |table| {
            table.reading = Some(reading);
            table.lost = false;
            table.watches.clone()
        })
    });
    for watch in watches {
        evaluate(cx, watch, Some(reading));
    }
    cx.changed("reading");
    cx.changed("idle_ms");
    cx.changed("inhibitors");
}

/// The connection ended: nothing is idle any more, and the holds went with it.
fn lost(cx: &Cx<'_>, why: &str) {
    let (watches, holds, first) = IDLE.with(|idle| {
        idle.with(cx.ctx(), |table| {
            table.reading = None;
            table.lost = true;
            let first = !table.reported;
            table.reported = true;
            (table.watches.clone(), std::mem::take(&mut table.holds), first)
        })
    });
    for (hold, _) in holds {
        let _ = cx.with_state::<Hold, _>(hold, |state| state.alive = false);
        cx.later_on(hold, move |cx| cx.unhold(hold));
    }
    for watch in watches {
        let resumed = cx
            .with_state::<IdleWatchState, _>(watch, |state| {
                state.idle = false;
                std::mem::take(&mut state.told)
            })
            .unwrap_or(false);
        if resumed {
            tell(cx, watch, "resume");
        }
    }
    if first {
        cx.log(
            abi::LOG_WARN,
            &format!("gnoblin.idle: the connection to the compositor ended ({why}); the session's holds went with it"),
        );
    }
}

/// `watch`.
fn watch(cx: &Cx<'_>, args: &[Val]) -> Res<Val> {
    let ms = args[0].double()?;
    if !ms.is_finite() || ms <= 0.0 || ms > MAX_IDLE_MS {
        return Err(Fail::type_error(format!(
            "gnoblin.idle.watch: ms must be a number above 0 and at most {MAX_IDLE_MS}"
        )));
    }
    let ctx = cx.ctx();
    let full = IDLE.with(|idle| idle.with(ctx, |table| table.watches.len() >= MAX_WATCHES));
    if full {
        return Err(Fail::type_error(format!(
            "gnoblin.idle.watch: a generation has at most {MAX_WATCHES} live watches"
        )));
    }
    connect(cx);
    let id = IDLE.with(|idle| {
        idle.with(ctx, |table| {
            table.count += 1;
            format!("idle-{}", table.count)
        })
    });
    let obj = cx.spawn(
        "idle_watch",
        IdleWatchState {
            id,
            ms,
            idle: false,
            told: false,
            alive: true,
        },
    )?;
    cx.hold(obj)?;
    if let Some(given) = args.get(1).filter(|value| !value.is_none()) {
        let mut regs = Vec::new();
        listener::add(cx, obj, &mut regs, given)?;
    }
    // A reading the library already has decides the first state, so a watch made while the session is idle does not wait for the next
    // change of the counter, and `is_idle` is right when this call returns. The `idle` is told from the next turn and not here: the
    // script adds its listeners to the handle this call returns, and a signal that nothing hears when it is queued is not queued at all.
    // Told here, the one `idle` would be lost for good, because the watch would be idle already and tells it once.
    let reading = reading_now(ctx);
    IDLE.with(|idle| {
        idle.with(ctx, |table| {
            table.watches.push(obj);
            if reading.is_some() {
                table.reading = reading;
            }
        });
    });
    let idle = cx
        .with_state::<IdleWatchState, _>(obj, |state| {
            state.idle = reads_idle(ctx, state.ms, reading).unwrap_or(false);
            state.idle
        })
        .unwrap_or(false);
    if idle {
        cx.later_on(obj, move |cx| announce(cx, obj));
    }
    cx.handout(obj)
}

/// Ends a watch: its `closed` is told once.
fn cancel(cx: &Cx<'_>, watch: &mut IdleWatchState) {
    if !watch.alive {
        return;
    }
    watch.alive = false;
    watch.idle = false;
    watch.told = false;
    let obj = cx.me();
    IDLE.with(|idle| idle.with(cx.ctx(), |table| table.watches.retain(|held| *held != obj)));
    let me = cx.object_value(obj);
    cx.emit("closed", vec![me, Val::Text("cancelled".to_owned())]);
    // What is queued for the watch is told first, and then the library lets go of it.
    cx.later_on(obj, move |cx| cx.unhold(obj));
    close_unused(cx.ctx());
}

/// `inhibit`.
fn inhibit(cx: &Cx<'_>, holder: &str) -> Res<Val> {
    if holder.is_empty() {
        return Err(Fail::type_error(
            "gnoblin.idle.inhibit: the holder must be a non-empty string",
        ));
    }
    let ctx = cx.ctx();
    let held = IDLE.with(|idle| {
        idle.with(ctx, |table| {
            table.holds.iter().find(|(_, name)| name == holder).map(|(obj, _)| *obj)
        })
    });
    if let Some(obj) = held {
        return cx.handout(obj);
    }
    let connected = connect(cx);
    let obj = cx.spawn(
        "idle_inhibitor",
        Hold {
            holder: holder.to_owned(),
            alive: connected,
        },
    )?;
    cx.hold(obj)?;
    let service = cx.me();
    if connected {
        let sent = send(ctx, "idle.inhibit", "inhibit", holder, move |code| {
            let _ = crate::object::run_in(ctx, service, |cx| refused(cx, obj, code));
        });
        match sent {
            Ok(()) => IDLE.with(|idle| idle.with(ctx, |table| table.holds.push((obj, holder.to_owned())))),
            Err(fail) => {
                cx.log(
                    abi::LOG_WARN,
                    &format!("gnoblin.idle: the hold {holder:?} was not sent: {fail}"),
                );
                let _ = cx.with_state::<Hold, _>(obj, |state| state.alive = false);
                cx.later_on(obj, move |cx| cx.unhold(obj));
            }
        }
    } else {
        cx.later_on(obj, move |cx| cx.unhold(obj));
    }
    cx.handout(obj)
}

/// The compositor refused a hold: it is not a hold, and `alive` says so.
fn refused(cx: &Cx<'_>, obj: Obj, code: &str) {
    let removed = IDLE.with(|idle| {
        idle.with(cx.ctx(), |table| {
            let before = table.holds.len();
            table.holds.retain(|(held, _)| *held != obj);
            table.holds.len() != before
        })
    });
    if !removed {
        return;
    }
    let holder = cx
        .with_state::<Hold, _>(obj, |state| {
            state.alive = false;
            state.holder.clone()
        })
        .unwrap_or_default();
    cx.log(
        abi::LOG_WARN,
        &format!("gnoblin.idle: the compositor refused the hold {holder:?}: {code}"),
    );
    cx.later_on(obj, move |cx| cx.unhold(obj));
    close_unused(cx.ctx());
}

/// Gives a hold back.
fn release(cx: &Cx<'_>, hold: &mut Hold) {
    if !hold.alive {
        return;
    }
    hold.alive = false;
    let obj = cx.me();
    IDLE.with(|idle| idle.with(cx.ctx(), |table| table.holds.retain(|(held, _)| *held != obj)));
    // The answer is waited for, so the connection does not close under the command before it went out (`close_unused`). A refusal
    // changes nothing: the hold is not the script's any more either way.
    if let Err(fail) = send(cx.ctx(), "idle.uninhibit", "uninhibit", &hold.holder, |_| {}) {
        cx.log(
            abi::LOG_WARN,
            &format!("gnoblin.idle: a hold was not given back: {fail}"),
        );
    }
    cx.later_on(obj, move |cx| cx.unhold(obj));
    close_unused(cx.ctx());
}

pub(super) fn register(builder: &mut Builder) {
    let _ = builder
        .class::<IdleWatchState>("idle_watch")
        .ctor(|_, _| {
            Err(Fail::refused(
                ErrorCode::Unsupported,
                "a watch is made with `gnoblin.idle.watch`",
            ))
        })
        .get("id", |state, _| Ok(Val::Text(state.id.clone())))
        .get("ms", |state, _| Ok(Val::Double(state.ms)))
        .get("is_idle", |state, _| Ok(Val::Bool(state.idle)))
        .get("alive", |state, _| Ok(Val::Bool(state.alive)))
        .method("cancel", |state, cx, _| {
            cancel(cx, state);
            Ok(Val::None)
        });
    let _ = builder
        .class::<Hold>("idle_inhibitor")
        .ctor(|_, _| {
            Err(Fail::refused(
                ErrorCode::Unsupported,
                "a hold is made with `gnoblin.idle.inhibit`",
            ))
        })
        .get("holder", |state, _| Ok(Val::Text(state.holder.clone())))
        .get("alive", |state, _| Ok(Val::Bool(state.alive)))
        .method("release", |state, cx, _| {
            release(cx, state);
            Ok(Val::None)
        });
    let _ = builder
        .class::<()>("idle")
        .ctor(|cx, _| {
            let me = cx.me();
            IDLE.with(|idle| idle.with(cx.ctx(), |table| table.service = me));
            Ok(())
        })
        .get("reading", |_, cx| match reading_now(cx.ctx()) {
            Some((idle_ms, inhibitors)) => {
                glue::record(cx, "idle_reading", vec![Val::Uint(idle_ms), Val::Uint(inhibitors)])
            }
            None => Ok(Val::None),
        })
        .get("idle_ms", |_, cx| {
            Ok(Val::Uint(reading_now(cx.ctx()).map_or(0, |(idle_ms, _)| idle_ms)))
        })
        .get("inhibitors", |_, cx| {
            Ok(Val::Uint(reading_now(cx.ctx()).map_or(0, |(_, inhibitors)| inhibitors)))
        })
        .get("watches", |_, cx| {
            let live: Vec<Obj> = IDLE.with(|idle| idle.with(cx.ctx(), |table| table.watches.clone()));
            live.into_iter()
                .map(|obj| cx.handout(obj))
                .collect::<Res<Vec<Val>>>()
                .map(Val::List)
        })
        .method("watch", |_, cx, args| watch(cx, args))
        .method("inhibit", |_, cx, args| inhibit(cx, args[0].text()?));
}

/// The generation ended: every hold is given back, and its table goes.
pub(super) fn forget(ctx: GnoblinCtx) {
    let Some(table) = IDLE.with(|idle| idle.take(ctx)) else {
        return;
    };
    for (_, holder) in table.holds {
        let mut args = Fields::new();
        args.insert("holder".to_owned(), Value::Text(holder));
        let _ = glue::owner_fire("idle.uninhibit", "idle", "uninhibit", args);
    }
}
