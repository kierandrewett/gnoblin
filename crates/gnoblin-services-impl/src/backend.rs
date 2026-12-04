//! What a service's client shares with the generations that read it: one reading at process scope, and the generations to tell when it
//! changes.
//!
//! A client (UPower's, on the library's D-Bus thread) folds what it hears into a reading and [`ServiceReading::publish`]es it. Each
//! generation that reads the service [`ServiceReading::subscribe`]s with the core's poster for it: a reading that differs from the last one posts the
//! generation one turn, and a turn already posted and not yet run is not posted again, so a burst of changes is told once, from the
//! generation's next turn. The turn reads the reading as it is then. A generation's reads never wait for the client: they read what it
//! last published.
//!
//! The reading outlives every generation, and so does the client that publishes it: a reload subscribes the new generation to the
//! reading the client already has.
//!
//! A service whose reading is a few properties of its one object (`power`, `privacy`) is a [`FlatReading`]: its turn tells each property
//! that reads differently from what the generation last told, then `changed` ([`ServiceReading::tell_flat`]).

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::LocalKey;

use gnoblin_core::host::Poster;
use gnoblin_core_abi::GnoblinCtx;
use gnoblin_object::server::Cx;
use gnoblin_object::{Fail, Obj, Res, Val};

/// The namespace of the core's classes: the `operation` a method of a service returns is one of them.
const CORE: &str = "gnoblin.model";

/// The answer to a call of a plugin that a client settles later: the core `operation` the plugin holds, settled on the generation's plugin
/// thread. A method that returns one calls [`Reply::begin`], hands the plugin [`Reply::handle`], and gives the reply to the client, which
/// calls [`Reply::settle`] once.
pub(crate) struct Reply {
    poster: Poster,
    op: u64,
}

impl Reply {
    /// An operation of generation `ctx`, not settled yet. Plugin thread.
    pub(crate) fn begin(ctx: GnoblinCtx) -> Res<Reply> {
        let g = gnoblin_core::private::gnoblin_for(ctx).map_err(Fail::from)?;
        let op = gnoblin_core::private::operation_begin(&g).map_err(Fail::from)?;
        Ok(Reply { poster: g.poster(), op })
    }

    /// The operation as the value the method returns: the reference `operation_begin` gave is the one the plugin gets.
    pub(crate) fn handle(&self) -> Val {
        Val::Foreign {
            namespace: CORE.to_owned(),
            obj: self.op,
        }
    }

    /// Settles the operation from the generation's next turn. A generation that ended has had it settled `cancelled` by the core.
    pub(crate) fn settle(self, outcome: Result<(), (&'static str, String)>) {
        let op = self.op;
        let _ = self.poster.post(move |g| {
            let outcome = match &outcome {
                Ok(()) => Ok(()),
                Err((code, words)) => Err((*code, words.as_str())),
            };
            let _ = gnoblin_core::private::operation_finish(g, op, outcome);
        });
    }
}

/// Why a service does not read its system service, in the words of the catalog's `reason`. Each service uses the ones its client can
/// meet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    /// It does: the readings are the system service's.
    None,
    /// The client has not had an answer yet.
    Starting,
    /// The system service is not there: its name is not on the bus, or PipeWire's socket does not answer.
    #[cfg_attr(not(any(feature = "dbus", feature = "pipewire")), allow(dead_code))]
    NotRunning,
    /// The bus cannot be reached, for the reason given.
    #[cfg_attr(not(feature = "dbus"), allow(dead_code))]
    NoBus(String),
    /// The session's privacy agent answered but cannot read PipeWire.
    #[cfg_attr(not(feature = "dbus"), allow(dead_code))]
    NoPipewire,
    /// The library was built without the client (D-Bus or PipeWire).
    #[cfg_attr(all(feature = "dbus", feature = "pipewire"), allow(dead_code))]
    Unsupported,
}

impl Reason {
    /// The text `reason` reads.
    pub(crate) fn text(&self) -> String {
        match self {
            Reason::None => String::new(),
            Reason::Starting => "starting".to_owned(),
            Reason::NotRunning => "not-running".to_owned(),
            Reason::NoBus(error) => format!("no-bus: {error}"),
            Reason::NoPipewire => "no-pipewire".to_owned(),
            Reason::Unsupported => "unsupported".to_owned(),
        }
    }
}

/// One generation that reads a service.
struct Subscriber {
    poster: Poster,
    /// A turn is posted and has not run yet.
    pending: Arc<AtomicBool>,
}

struct ReadingState<R> {
    reading: R,
    subscribers: BTreeMap<GnoblinCtx, Subscriber>,
}

/// A service's reading and the generations to tell when it changes. `tell` is what a posted turn runs on the generation's plugin thread.
pub(crate) struct ServiceReading<R> {
    inner: Mutex<ReadingState<R>>,
    tell: fn(GnoblinCtx),
}

impl<R: Clone + PartialEq> ServiceReading<R> {
    /// A service whose reading starts as `initial` and whose generations are told by `tell`.
    pub(crate) const fn new(initial: R, tell: fn(GnoblinCtx)) -> ServiceReading<R> {
        ServiceReading {
            inner: Mutex::new(ReadingState {
                reading: initial,
                subscribers: BTreeMap::new(),
            }),
            tell,
        }
    }

    fn lock(&self) -> MutexGuard<'_, ReadingState<R>> {
        // A panic while the lock was held left a reading that is whole (it is replaced in one assignment), so it is still read.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The reading as it is now.
    pub(crate) fn reading(&self) -> R {
        self.lock().reading.clone()
    }

    /// Runs `read` on the reading as it is now, without copying it. `read` must not reach this service again: it holds the lock.
    pub(crate) fn with_reading<T>(&self, read: impl FnOnce(&R) -> T) -> T {
        read(&self.lock().reading)
    }

    /// The client's new reading. When it differs from the last, each subscribed generation is posted a turn, unless one is pending.
    pub(crate) fn publish(&self, reading: R) {
        let inner = &mut *self.lock();
        if inner.reading == reading {
            return;
        }
        inner.reading = reading;
        self.post_turns(inner);
    }

    /// Changes the reading in place, under the lock, so a change of the client's and one of a plugin's cannot overwrite each other. As
    /// [`ServiceReading::publish`], the generations are posted a turn when it differs afterwards. `change` must not reach this service
    /// again.
    pub(crate) fn modify(&self, change: impl FnOnce(&mut R)) {
        let inner = &mut *self.lock();
        let mut next = inner.reading.clone();
        change(&mut next);
        if inner.reading == next {
            return;
        }
        inner.reading = next;
        self.post_turns(inner);
    }

    fn post_turns(&self, inner: &ReadingState<R>) {
        let tell = self.tell;
        for (&ctx, subscriber) in &inner.subscribers {
            if subscriber.pending.swap(true, Ordering::AcqRel) {
                continue;
            }
            let pending = Arc::clone(&subscriber.pending);
            let posted = subscriber.poster.post(move |_g| {
                pending.store(false, Ordering::Release);
                tell(ctx);
            });
            // A generation the core no longer posts to has retired; its end takes the subscription away.
            if posted.is_err() {
                subscriber.pending.store(false, Ordering::Release);
            }
        }
    }

    /// Tells generation `ctx` of every later change of the reading, through `poster`.
    pub(crate) fn subscribe(&self, ctx: GnoblinCtx, poster: Poster) {
        self.lock().subscribers.insert(
            ctx,
            Subscriber {
                poster,
                pending: Arc::new(AtomicBool::new(false)),
            },
        );
    }

    /// Generation `ctx` ended: it is told nothing more.
    pub(crate) fn unsubscribe(&self, ctx: GnoblinCtx) {
        self.lock().subscribers.remove(&ctx);
    }
}

/// A reading a service tells property by property, then with its `changed` signal.
pub(crate) trait FlatReading: Clone + PartialEq {
    /// The names of the properties that read differently in `self` and `other`, in catalog order.
    fn differences(&self, other: &Self) -> Vec<&'static str>;
}

/// What a generation's service last told: its object, and the reading its listeners know.
pub(crate) struct FlatTold<R> {
    service: Obj,
    reading: R,
}

/// The generations of a plugin thread that have a flat service, by context.
pub(crate) type ToldGenerations<R> = RefCell<BTreeMap<GnoblinCtx, FlatTold<R>>>;

impl<R: FlatReading> ServiceReading<R> {
    /// The generation of `cx` got the service: it is told every later change from what it reads now.
    pub(crate) fn attach_flat(&self, cx: &Cx<'_>, told: &'static LocalKey<ToldGenerations<R>>) -> Res<()> {
        let ctx = cx.ctx();
        let g = gnoblin_core::private::gnoblin_for(ctx).map_err(Fail::from)?;
        self.subscribe(ctx, g.poster());
        let reading = self.reading();
        told.with(|generations| {
            generations.borrow_mut().insert(
                ctx,
                FlatTold {
                    service: cx.me(),
                    reading,
                },
            )
        });
        Ok(())
    }

    /// The turn a change posted to generation `ctx`: tells each property that reads differently from what it last told, then `changed`.
    pub(crate) fn tell_flat(&self, ctx: GnoblinCtx, told: &'static LocalKey<ToldGenerations<R>>) {
        let now = self.reading();
        let Some((service, changed)) = told.with(|generations| {
            let mut generations = generations.borrow_mut();
            let told = generations.get_mut(&ctx)?;
            let changed = told.reading.differences(&now);
            told.reading = now;
            Some((told.service, changed))
        }) else {
            return;
        };
        if changed.is_empty() {
            return;
        }
        let _ = crate::object::with_lib(|lib| {
            let _ = lib.with_cx(ctx, service, |cx| {
                for name in &changed {
                    cx.changed(name);
                }
                cx.emit("changed", Vec::new());
            });
            lib.flush(ctx);
        });
    }

    /// Generation `ctx` ended: it is told nothing more.
    pub(crate) fn forget_flat(&self, ctx: GnoblinCtx, told: &'static LocalKey<ToldGenerations<R>>) {
        self.unsubscribe(ctx);
        told.with(|generations| generations.borrow_mut().remove(&ctx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_reason_reads_as_the_catalog_spells_it() {
        assert_eq!(Reason::None.text(), "");
        assert_eq!(Reason::Starting.text(), "starting");
        assert_eq!(Reason::NotRunning.text(), "not-running");
        assert_eq!(Reason::NoBus("refused".to_owned()).text(), "no-bus: refused");
        assert_eq!(Reason::NoPipewire.text(), "no-pipewire");
        assert_eq!(Reason::Unsupported.text(), "unsupported");
    }
}
