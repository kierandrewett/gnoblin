//! Events between plugins: `event_subscribe` and `event_emit`.
//!
//! A plugin emits an event under a name it chooses (`osd::shown`, by the convention of exports) with arguments (booleans,
//! integers, doubles and text), and every subscription to that name of every serving generation hears it, the emitter's
//! own included. Unlike an export, an event has any number of listeners and no answer.
//!
//! - **Delivery is later, on the plugin host thread.** An emit queues the event and returns; the host delivers the queue
//!   between dispatches ([`serve_queued`]), in the order the events were emitted, each to its subscriptions in the order
//!   they were made, under the callback budget. So an emit from inside a callback never runs another plugin's code inside it.
//! - **A subscription belongs to its generation.** It ends with it, or with `remove`; a staged generation hears nothing
//!   until it serves.
//! - **An event nobody listens to is dropped.** Nothing is kept for a subscription made later.
#![allow(unsafe_code)]

use core::ffi::c_void;
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use gnoblin_core_abi::{self as abi, GnoblinCtx, GnoblinDropFn, GnoblinInvokeFn, GnoblinReg};
use gnoblin_object::Val;
use gnoblin_object::wire::{Arena, from_raw, none_value, to_raw};
use gnoblin_plugin_host::generation::{CallbackOutcome, GenerationState};
use gnoblin_plugin_host::handle::{KIND_REG, encode};

use crate::guard::set_code_error;
use crate::registry::{self, HOST, Subscription};
use crate::{budget, log};

/// One subscription to a name.
struct Listener {
    /// Which subscription it is: the key its registration's cleanup removes.
    key: u64,
    generation: u64,
    invoke: GnoblinInvokeFn,
    user: usize,
}

/// One argument of an event, as it waits in the queue: a [`Val`] of the kinds an event carries, which a [`Val`] of any
/// kind (a closure, an object) is not.
#[derive(Debug)]
enum Arg {
    Bool(bool),
    Int(i64),
    Uint(u64),
    Double(f64),
    Text(String),
}

impl Arg {
    /// The argument a value is, or `None` for a value of another kind.
    fn from_val(value: Val) -> Option<Self> {
        match value {
            Val::Bool(flag) => Some(Self::Bool(flag)),
            Val::Int(number) => Some(Self::Int(number)),
            Val::Uint(number) => Some(Self::Uint(number)),
            Val::Double(number) => Some(Self::Double(number)),
            Val::Text(text) => Some(Self::Text(text)),
            _ => None,
        }
    }

    fn to_val(&self) -> Val {
        match self {
            Self::Bool(flag) => Val::Bool(*flag),
            Self::Int(number) => Val::Int(*number),
            Self::Uint(number) => Val::Uint(*number),
            Self::Double(number) => Val::Double(*number),
            Self::Text(text) => Val::Text(text.clone()),
        }
    }
}

/// Every subscription by name, and the events waiting for the plugin host thread.
#[derive(Default)]
struct Events {
    next_key: u64,
    listeners: BTreeMap<String, Vec<Listener>>,
    queued: Vec<(String, Vec<Arg>)>,
}

static EVENTS: LazyLock<Mutex<Events>> = LazyLock::new(Mutex::default);

fn events() -> MutexGuard<'static, Events> {
    EVENTS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The name of the plugin of `generation`, as `config.kdl` names it.
fn plugin_name(generation: u64) -> String {
    HOST.info(generation)
        .map(|info| info.plugin_name.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| format!("generation {generation}"))
}

/// `event_subscribe`: adopts `user`, returning the subscription's registration, or zero (with `user` not adopted and the last
/// error set).
pub(crate) fn subscribe(
    ctx: GnoblinCtx,
    name: &str,
    invoke: GnoblinInvokeFn,
    user: *mut c_void,
    drop_user: Option<GnoblinDropFn>,
) -> GnoblinReg {
    const WHAT: &str = "event_subscribe";
    if name.is_empty() {
        set_code_error(abi::E_ERR, format!("{WHAT}: an event needs a name"));
        return 0;
    }
    let Ok(owner) = registry::check_ctx(ctx, WHAT, true) else {
        return 0;
    };
    let key = {
        let mut events = events();
        events.next_key += 1;
        events.next_key
    };
    let removed_name = name.to_owned();
    let subscription = Subscription {
        // The listener is a registration of the generation for its lifetime and its cleanup only: no core event is for it.
        matches: Box::new(|_| false),
        call: Arc::new(|_| CallbackOutcome::Handled),
        cleanup: Some(Box::new(move || remove(&removed_name, key))),
    };
    let id = match registry::subscribe(ctx, WHAT, subscription, user, drop_user) {
        Ok(id) => id,
        Err(_) => return 0,
    };
    events().listeners.entry(name.to_owned()).or_default().push(Listener {
        key,
        generation: owner,
        invoke,
        user: user as usize,
    });
    encode(KIND_REG, id)
}

/// A subscription's registration ended.
fn remove(name: &str, key: u64) {
    let mut events = events();
    if let Some(listeners) = events.listeners.get_mut(name) {
        listeners.retain(|listener| listener.key != key);
        if listeners.is_empty() {
            events.listeners.remove(name);
        }
    }
}

/// `event_emit`: queues the event `name` with `values` for the plugin host thread. `E_ERR` (with the last error) for an empty
/// name or an argument that is not a boolean, an integer, a double or text; the context's own error for one that is not live.
pub(crate) fn emit(ctx: GnoblinCtx, name: &str, values: Vec<Val>) -> i32 {
    const WHAT: &str = "event_emit";
    if let Err(code) = registry::check_ctx(ctx, WHAT, true) {
        return code;
    }
    if name.is_empty() {
        set_code_error(abi::E_ERR, format!("{WHAT}: an event needs a name"));
        return abi::E_ERR;
    }
    let mut args = Vec::with_capacity(values.len());
    for (at, value) in values.into_iter().enumerate() {
        let Some(arg) = Arg::from_val(value) else {
            // The value itself is not named: it may be secret text.
            set_code_error(
                abi::E_ERR,
                format!("{WHAT}: argument {at} of {name} is not a boolean, an integer, a double or text"),
            );
            return abi::E_ERR;
        };
        args.push(arg);
    }
    events().queued.push((name.to_owned(), args));
    crate::wake::signal();
    abi::E_OK
}

/// Delivers every queued event, in the order they were emitted, to the subscriptions of serving generations. Plugin host
/// thread, between dispatches. True when an event was delivered to anyone.
pub(crate) fn serve_queued() -> bool {
    let queued = std::mem::take(&mut events().queued);
    let mut delivered = false;
    for (name, args) in queued {
        // The listeners are read for each event, so one that an earlier event's callback removed hears nothing more.
        let listeners: Vec<(u64, GnoblinInvokeFn, usize)> = events()
            .listeners
            .get(&name)
            .into_iter()
            .flatten()
            .filter(|listener| HOST.state_of(listener.generation) == Some(GenerationState::Active))
            .map(|listener| (listener.generation, listener.invoke, listener.user))
            .collect();
        for (generation, invoke, user) in listeners {
            delivered = true;
            let arena = Arena::new();
            let values: Vec<Val> = args.iter().map(Arg::to_val).collect();
            let raws: Vec<_> = values.iter().map(|value| to_raw(value, &arena)).collect();
            let mut out = none_value();
            let rc = {
                let label: Arc<str> = Arc::from(format!("event {name}"));
                let _watch = budget::watch(generation, &label);
                // SAFETY: `invoke` and `user` came from one `event_subscribe` of a generation that serves on this thread, the
                // plugin host thread. `raws` and what they point at (in `values` and `arena`) live for the whole call, and `out` is
                // a value set to none.
                unsafe { invoke(user as *mut c_void, 0, raws.as_ptr(), raws.len(), &raw mut out) }
            };
            // SAFETY: `out` is the listener's answer, lent until the next call into the plugin: it is read now, and only to
            // free it.
            let answer = unsafe { from_raw(&out, false) };
            arena.finish(false);
            if rc != abi::E_OK {
                let words = match answer {
                    Ok(Val::Text(words)) if !words.is_empty() => words,
                    _ => format!("code {rc}"),
                };
                let plugin = plugin_name(generation);
                log::warn!(
                    plugin = plugin.as_str(),
                    "the plugin {plugin} failed on the event {name}: {words}"
                );
            }
        }
    }
    delivered
}

/// The plugin host ends: the events still queued are dropped.
pub(crate) fn reset() {
    events().queued.clear();
}

#[cfg(test)]
mod tests {
    use core::ffi::c_void;
    use std::sync::Mutex;

    use gnoblin_core_abi::{self as abi, GnoblinCtx, GnoblinMemberId, GnoblinValue};
    use gnoblin_object::wire::from_raw;
    use gnoblin_plugin_host::generation::GenerationInfo;
    use gnoblin_plugin_host::handle::{KIND_CTX, encode};

    use super::{HOST, Val, emit, serve_queued, subscribe};

    /// What the listeners heard, as `who name arguments`.
    static HEARD: Mutex<Vec<String>> = Mutex::new(Vec::new());

    /// An active generation of `plugin`, called `name`, on this thread.
    fn open(plugin: u64, name: &str) -> GnoblinCtx {
        let id = HOST.new_generation(GenerationInfo {
            plugin,
            plugin_name: name.to_owned(),
            ..GenerationInfo::default()
        });
        let ctx = encode(KIND_CTX, id);
        crate::registry::activate(ctx).expect("the generation activates");
        ctx
    }

    /// A listener that records who heard what: `user` points at a `&'static str`.
    unsafe extern "C" fn record(
        user: *mut c_void,
        _member: GnoblinMemberId,
        args: *const GnoblinValue,
        n_args: usize,
        _out: *mut GnoblinValue,
    ) -> i32 {
        // SAFETY: the tests register `user` as a pointer to a `&'static str`, and the core passes `n_args` readable values.
        let (who, args) = unsafe { (*user.cast::<&'static str>(), core::slice::from_raw_parts(args, n_args)) };
        let words: Vec<String> = args
            .iter()
            // SAFETY: each value is the core's, readable for the call.
            .map(|arg| match unsafe { from_raw(arg, false) } {
                Ok(Val::Text(text)) => text,
                Ok(Val::Int(number)) => number.to_string(),
                other => format!("{other:?}"),
            })
            .collect();
        HEARD
            .lock()
            .expect("the record")
            .push(format!("{who} {}", words.join(" ")));
        abi::E_OK
    }

    static FIRST: &str = "first";
    static SECOND: &str = "second";

    fn listen(ctx: GnoblinCtx, name: &str, who: &'static &'static str) -> u64 {
        subscribe(ctx, name, record, core::ptr::from_ref(who).cast_mut().cast(), None)
    }

    #[test]
    fn an_event_reaches_every_listener_of_its_name_later_in_order_and_none_after_its_generation_goes() {
        let first = open(920, "first-plugin");
        let second = open(921, "second-plugin");
        assert_ne!(listen(first, "test::shown", &FIRST), 0);
        assert_ne!(listen(second, "test::shown", &SECOND), 0);
        assert_ne!(listen(second, "test::other", &SECOND), 0);

        assert_eq!(
            emit(first, "test::shown", vec![Val::Text("volume".to_owned()), Val::Int(40)]),
            abi::E_OK
        );
        assert_eq!(emit(second, "test::shown", vec![Val::Int(1)]), abi::E_OK);
        assert!(
            HEARD.lock().expect("the record").is_empty(),
            "an emit runs no listener itself"
        );
        assert!(serve_queued());
        assert_eq!(
            std::mem::take(&mut *HEARD.lock().expect("the record")),
            ["first volume 40", "second volume 40", "first 1", "second 1"],
            "each event reaches every listener of its name, the emitter's own included, in order"
        );

        crate::host::close_generation(second);
        assert_eq!(emit(first, "test::shown", vec![]), abi::E_OK);
        assert_eq!(emit(first, "test::nobody", vec![]), abi::E_OK);
        assert!(serve_queued());
        assert_eq!(
            std::mem::take(&mut *HEARD.lock().expect("the record")),
            ["first "],
            "a retired generation hears nothing, and an event nobody listens to is dropped"
        );

        assert_eq!(emit(first, "", vec![]), abi::E_ERR, "an event needs a name");
        assert_eq!(
            emit(first, "test::shown", vec![Val::Int(1), Val::Bytes(vec![1])]),
            abi::E_ERR,
            "an event carries booleans, integers, doubles and text only"
        );
        assert!(
            crate::guard::last_error().contains("argument 1 of test::shown is not a boolean"),
            "the refusal names the argument: {}",
            crate::guard::last_error()
        );
        assert!(!serve_queued(), "a refused event is not queued");
        assert_eq!(listen(first, "", &FIRST), 0);
        crate::host::close_generation(first);
        assert_ne!(
            emit(first, "test::shown", vec![]),
            abi::E_OK,
            "a retired generation emits nothing"
        );
        assert!(!serve_queued());
    }
}
