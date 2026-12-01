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

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use gnoblin_core::host::Poster;
use gnoblin_core_abi::GnoblinCtx;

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

/// A service's reading and the generations to tell when it changes. `tell` is what a posted turn runs on the generation's shell thread.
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

    /// The client's new reading. When it differs from the last, each subscribed generation is posted a turn, unless one is pending.
    pub(crate) fn publish(&self, reading: R) {
        let inner = &mut *self.lock();
        if inner.reading == reading {
            return;
        }
        inner.reading = reading;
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
