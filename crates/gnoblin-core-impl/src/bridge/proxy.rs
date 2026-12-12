//! What the host registers with the real table in place of a program's callback: a proxy per remote id.
//!
//! A proxy is an `Rc<Remote>` whose raw pointer is the callback's `user`. When the table runs it, the proxy sends `Invoke` and
//! answers at once (`DESIGN.md`, "What the host answers when it cannot wait"); when the table lets go of it, `drop_user` sends `Drop`,
//! but only for a proxy the program handed over in a call that succeeded: a call that failed adopted nothing, and the program
//! forgets those ids by itself. Proxies live on the plugin host thread, where the table runs and releases them.
#![allow(unsafe_code)]

use core::ffi::c_void;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gnoblin_bridge_client::raw::{self, Arena, Closures, RawClosure};
use gnoblin_bridge_client::wire::{Message, Payload, Value, kind};
use gnoblin_core_abi::{
    self as abi, GnoblinAnswer, GnoblinClaimEvent, GnoblinClosure, GnoblinCtx, GnoblinDropFn, GnoblinEvent,
    GnoblinInvokeFn, GnoblinMemberId, GnoblinNodeEvent, GnoblinProcessExit, GnoblinValue,
};

use super::link::Link;
use crate::log;

/// How a proxy of the object protocol's invoke answers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answers {
    /// A signal listener or an event: the program runs it on its next dispatch, and the table is answered `E_OK` at once.
    Never,
    /// A closure or an implemented method: the host waits up to [`super::ANSWER_WITHIN`] for the program's answer, as an
    /// implementation in the host would be waited for. A late one fails the ask with `E_BUSY` ("no answer yet: ask again", its words
    /// as the value), which a library treats as it does a busy implementation (std's layout pass keeps the windows where they are
    /// and computes the workspace again); the late answer is kept for an ask that cannot wait (one made while the program's own
    /// message is handled), which is answered with the last answer at once.
    Last,
    /// An export: a synchronous call cannot wait for the program, so it is refused.
    Refused,
}

/// One callback of a program, as the host holds it.
pub(crate) struct Remote {
    link: Arc<Link>,
    /// The program's id for the callback.
    pub(crate) id: u64,
    /// The generation that handed it over: whose block a `CONFIG` sends.
    ctx: GnoblinCtx,
    answers: Answers,
    /// The call that handed it over succeeded: the table holds it, and its end is the program's to hear.
    adopted: Cell<bool>,
    /// The table let go of it already.
    dropped: Cell<bool>,
    /// The program's last answer of each member.
    last: RefCell<HashMap<GnoblinMemberId, (i32, Value)>>,
    /// What the last answer lent the table points into, kept until the next.
    lent: RefCell<Option<(Box<Value>, Arena)>>,
}

thread_local! {
    /// The tokens of the asks a program has not answered: the proxy and member its answer is kept for.
    static ASKED: RefCell<HashMap<u64, (Weak<Remote>, GnoblinMemberId)>> = RefCell::new(HashMap::new());
}

/// The next token of an ask, shared with the export calls: never zero, which means no answer is wanted.
pub(crate) fn next_token() -> u64 {
    thread_local! {
        static NEXT: Cell<u64> = const { Cell::new(0) };
    }
    NEXT.with(|next| {
        let token = next.get() + 1;
        next.set(token);
        token
    })
}

/// The program answered `token`: when it was a proxy's ask, its answer is kept for the next. False when the token is no proxy's.
pub(crate) fn answered(token: u64, rc: i32, value: Value) -> bool {
    let Some((remote, member)) = ASKED.with(|asked| asked.borrow_mut().remove(&token)) else {
        return false;
    };
    if let Some(remote) = remote.upgrade() {
        remote.last.borrow_mut().insert(member, (rc, value));
    }
    true
}

/// Whether the program answered the ask `token` (or it is no proxy's ask).
pub(crate) fn is_answered(token: u64) -> bool {
    ASKED.with(|asked| !asked.borrow().contains_key(&token))
}

/// Forgets the asks of proxies that are gone.
pub(crate) fn forget_dead_asks() {
    ASKED.with(|asked| asked.borrow_mut().retain(|_, (remote, _)| remote.strong_count() > 0));
}

impl Remote {
    pub(crate) fn new(link: &Arc<Link>, ctx: GnoblinCtx, id: u64, answers: Answers) -> Rc<Remote> {
        Rc::new(Remote {
            link: Arc::clone(link),
            id,
            ctx,
            answers,
            adopted: Cell::new(false),
            dropped: Cell::new(false),
            last: RefCell::new(HashMap::new()),
            lent: RefCell::new(None),
        })
    }

    /// The `user` pointer the table gets: one reference, which `drop_user` ([`release`]) gives back.
    pub(crate) fn user(this: &Rc<Remote>) -> *mut c_void {
        Rc::into_raw(Rc::clone(this)).cast_mut().cast()
    }

    /// The call that handed the proxy over ended: `kept` when it succeeded. A kept proxy the table already let go of is dropped in
    /// the program now; one that was not kept gives back the reference [`user`](Self::user) made, unless the table released it.
    pub(crate) fn settle(this: &Rc<Remote>, kept: bool) {
        if kept {
            this.adopted.set(true);
            if this.dropped.get() {
                this.link.send(&Message::Drop { id: this.id });
            }
        } else if !this.dropped.get() {
            // SAFETY: `user` made exactly one reference with `Rc::into_raw` for the table, which did not adopt it and so never
            // released it; this gives that reference back, once.
            unsafe { Rc::decrement_strong_count(Rc::as_ptr(this)) };
        }
    }

    fn invoke(&self, kind: u8, token: u64, payload: &Payload) {
        self.link.send(&Message::Invoke {
            id: self.id,
            kind,
            token,
            payload: payload.encode(),
        });
    }
}

/// The proxy behind a `user` pointer the table passes.
///
/// # Safety
///
/// `user` came from [`Remote::user`] and the table has not released it.
unsafe fn remote<'a>(user: *mut c_void) -> &'a Remote {
    // SAFETY: the caller's guarantee: the reference `user` holds keeps the proxy alive for the callback.
    unsafe { &*user.cast_const().cast::<Remote>() }
}

/// `drop_user` of every proxy: the table let go of it.
pub(crate) unsafe extern "C" fn release(user: *mut c_void) {
    // SAFETY: `user` is the reference `Remote::user` made for the table, which gives it back once, now.
    let this = unsafe { Rc::from_raw(user.cast_const().cast::<Remote>()) };
    this.dropped.set(true);
    if this.adopted.get() {
        this.link.send(&Message::Drop { id: this.id });
    }
}

/// `on_shutdown`'s proxy.
pub(crate) unsafe extern "C" fn shutdown(user: *mut c_void) {
    // SAFETY: the table runs the proxy with the `user` it registered.
    unsafe { remote(user) }.invoke(kind::SHUTDOWN, 0, &Payload::None);
}

/// `on_config`'s proxy: the block as the generation reads it now, then the callback.
pub(crate) unsafe extern "C" fn config(user: *mut c_void) {
    // SAFETY: as for `shutdown`.
    let this = unsafe { remote(user) };
    let block = crate::plugin_config::block(this.ctx).unwrap_or_default();
    this.link.send(&Message::Config {
        block: block.into_bytes(),
    });
    this.invoke(kind::CONFIG, 0, &Payload::None);
}

/// `on_signal`'s and `subscribe`'s proxy.
pub(crate) unsafe extern "C" fn event(user: *mut c_void, event: *const GnoblinEvent) -> i32 {
    // SAFETY: as for `shutdown`; the event is readable for the call.
    let (this, event) = unsafe { (remote(user), event.as_ref()) };
    let Some(event) = event else {
        return abi::E_OK;
    };
    // SAFETY: the table's event is well-formed for the call.
    match unsafe { raw::event_from_raw(event, &HostClosures::none()) } {
        Ok(event) => this.invoke(kind::EVENT, 0, &Payload::Event(event)),
        Err(error) => log::debug!("an event cannot cross to a program plugin: {error}"),
    }
    abi::E_OK
}

/// `on_change`'s, `on_node_created`'s and `on_node_destroyed`'s proxy.
pub(crate) unsafe extern "C" fn node(user: *mut c_void, event: *const GnoblinNodeEvent) -> i32 {
    // SAFETY: as for `event`.
    let (this, event) = unsafe { (remote(user), event.as_ref()) };
    let Some(event) = event else {
        return abi::E_OK;
    };
    // SAFETY: as for `event`.
    match unsafe { raw::node_event_from_raw(event, &HostClosures::none()) } {
        Ok(event) => this.invoke(kind::NODE, 0, &Payload::Node(event)),
        Err(error) => log::debug!("a node event cannot cross to a program plugin: {error}"),
    }
    abi::E_OK
}

/// The answer callback of `write_call`, `flush` and `call`.
pub(crate) unsafe extern "C" fn answer(user: *mut c_void, answer: *const GnoblinAnswer) -> i32 {
    // SAFETY: as for `event`.
    let (this, answer) = unsafe { (remote(user), answer.as_ref()) };
    if let Some(answer) = answer {
        // SAFETY: the answer's strings are readable for the call.
        this.invoke(
            kind::ANSWER,
            0,
            &Payload::Answer(unsafe { raw::answer_from_raw(answer) }),
        );
    }
    abi::E_OK
}

/// `claim`'s proxy.
pub(crate) unsafe extern "C" fn claim(user: *mut c_void, event: *const GnoblinClaimEvent) -> i32 {
    // SAFETY: as for `event`.
    let (this, event) = unsafe { (remote(user), event.as_ref()) };
    if let Some(event) = event {
        // SAFETY: the event's strings are readable for the call.
        this.invoke(
            kind::CLAIM,
            0,
            &Payload::Claim(unsafe { raw::claim_event_from_raw(event) }),
        );
    }
    abi::E_OK
}

/// `timer_add`'s proxy.
pub(crate) unsafe extern "C" fn timer(user: *mut c_void) -> i32 {
    // SAFETY: as for `shutdown`.
    unsafe { remote(user) }.invoke(kind::TIMER, 0, &Payload::None);
    abi::E_OK
}

/// `spawn`'s exit callback.
pub(crate) unsafe extern "C" fn exit(user: *mut c_void, exit: *const GnoblinProcessExit) -> i32 {
    // SAFETY: as for `event`.
    let (this, exit) = unsafe { (remote(user), exit.as_ref()) };
    if let Some(exit) = exit {
        // SAFETY: the exit's strings are readable for the call.
        this.invoke(kind::EXIT, 0, &Payload::Exit(unsafe { raw::exit_from_raw(exit) }));
    }
    abi::E_OK
}

/// The invoke of a closure, an implemented object, a listener, an event subscription and an export.
pub(crate) unsafe extern "C" fn invoke(
    user: *mut c_void,
    member: GnoblinMemberId,
    args: *const GnoblinValue,
    n: usize,
    out: *mut GnoblinValue,
) -> i32 {
    // SAFETY: as for `shutdown`.
    let this = unsafe { remote(user) };
    if this.answers == Answers::Refused {
        crate::guard::set_code_error(
            abi::E_UNSUPPORTED,
            "an export of a program plugin answers later, so a synchronous call cannot wait for it: call it with `gnoblinctl plugin \
             call` or a `call` binding",
        );
        return abi::E_UNSUPPORTED;
    }
    // SAFETY: the table lends `n` well-formed values for the call.
    let args = match unsafe { raw::values_from_raw(args, n, &HostClosures::none()) } {
        Ok(args) => args,
        Err(error) => {
            crate::guard::set_code_error(
                abi::E_TYPE,
                format!("a value cannot cross to a program plugin: {error}"),
            );
            return abi::E_TYPE;
        }
    };
    let payload = Payload::Invoke { member, args };
    if this.answers == Answers::Never {
        this.invoke(kind::INVOKE, 0, &payload);
        return abi::E_OK;
    }
    let token = next_token();
    // SAFETY: `user` is the reference the table holds; this borrows it without taking it, so nothing is released.
    let held = std::mem::ManuallyDrop::new(unsafe { Rc::from_raw(user.cast_const().cast::<Remote>()) });
    let weak = Rc::downgrade(&held);
    ASKED.with(|asked| asked.borrow_mut().insert(token, (weak, member)));
    this.invoke(kind::INVOKE, token, &payload);
    let late = super::await_answer(this.ctx, token) == Some(false);
    let (rc, value) = if late {
        let words = format!(
            "the program plugin did not answer within {} ms",
            super::ANSWER_WITHIN.as_millis()
        );
        crate::guard::set_code_error(abi::E_BUSY, &words);
        // A failing implementation gives its words as the value.
        (abi::E_BUSY, Value::Text(words.into_bytes()))
    } else {
        this.last
            .borrow()
            .get(&member)
            .cloned()
            .unwrap_or((abi::E_OK, Value::None))
    };
    // SAFETY: the table passes null or a writable value.
    if let Some(out) = unsafe { out.as_mut() } {
        let value = Box::new(value);
        let arena = Arena::new();
        let closures = HostClosures::new(&this.link, this.ctx, Answers::Last);
        *out = raw::value_to_raw(&value, &arena, &closures).unwrap_or_else(|_| raw::none_value());
        // A closure in an answer is the table's to keep.
        closures.settle(true);
        let previous = this.lent.borrow_mut().replace((value, arena));
        drop(previous);
    }
    rc
}

/// The closures values carry, as the host crosses them: a proxy of a program's closure goes back as its id, and a closure id the
/// program sends becomes a new proxy, kept by the table when the call that carried it succeeds ([`settle`](Self::settle)).
pub(crate) struct HostClosures {
    link: Option<(Arc<Link>, GnoblinCtx, Answers)>,
    made: RefCell<Vec<Rc<Remote>>>,
}

impl HostClosures {
    /// For values the host sends: a closure arriving is refused, as none is expected.
    pub(crate) fn none() -> HostClosures {
        HostClosures {
            link: None,
            made: RefCell::new(Vec::new()),
        }
    }

    /// For values a program sends over `link` for the generation `ctx`.
    pub(crate) fn new(link: &Arc<Link>, ctx: GnoblinCtx, answers: Answers) -> HostClosures {
        HostClosures {
            link: Some((Arc::clone(link), ctx, answers)),
            made: RefCell::new(Vec::new()),
        }
    }

    /// The call that carried the values ended: `kept` when it succeeded.
    pub(crate) fn settle(&self, kept: bool) {
        for remote in self.made.borrow_mut().drain(..) {
            Remote::settle(&remote, kept);
        }
    }
}

impl Drop for HostClosures {
    fn drop(&mut self) {
        // A caller that never settled made a call that did not carry the values.
        self.settle(false);
    }
}

impl Closures for HostClosures {
    fn outgoing(&self, closure: &GnoblinClosure) -> Result<u64, String> {
        match closure.invoke {
            Some(function) if std::ptr::fn_addr_eq(function, invoke as GnoblinInvokeFn) => {
                // SAFETY: a closure whose function is the proxy's carries a proxy's `user`, alive while the closure is.
                Ok(unsafe { remote(closure.user) }.id)
            }
            _ => Err("a closure of the compositor cannot run in a program plugin".to_owned()),
        }
    }

    fn incoming(&self, id: u64) -> Result<RawClosure, String> {
        let Some((link, ctx, answers)) = &self.link else {
            return Err(format!("closure {id} arrived where none is expected"));
        };
        let remote = Remote::new(link, *ctx, id, *answers);
        let user = Remote::user(&remote);
        self.made.borrow_mut().push(remote);
        Ok((invoke, user, Some(release as GnoblinDropFn)))
    }
}
