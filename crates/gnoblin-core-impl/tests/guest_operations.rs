#![allow(unsafe_code)]
//! The operations a guest library begins and settles through the core's table (`operation_begin`, `operation_finish`): the library of
//! desktop services hands them to a shell as the core's own `operation`. What is checked is what a shell can rely on: the operation
//! settles once and tells its `then` from the next turn, a second settle is refused and changes nothing, an operation the shell cancelled
//! cannot be settled again, an operation of the core's own cannot be settled by a guest, and one left pending when the generation ends
//! fails with `cancelled` and runs its `catch` while the shell's code is still mapped.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};

use gnoblin_core_abi::{self as abi, GnoblinCtx, GnoblinStr};
use gnoblin_core_impl::host;
use gnoblin_object::client::{Api, closure};
use gnoblin_object::{Obj, Val};

/// The core's registry is one per process, so the tests of this file take turns.
fn process_lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn last_error() -> String {
    // SAFETY: with a null buffer and zero capacity the call only returns the length.
    let len = unsafe { gnoblin_core_impl::gnoblin_last_error(std::ptr::null_mut(), 0) };
    let mut buf = vec![0_u8; len + 1];
    // SAFETY: `buf` is writable for `len + 1` bytes.
    let written = unsafe { gnoblin_core_impl::gnoblin_last_error(buf.as_mut_ptr(), buf.len()) };
    buf.truncate(written.min(len));
    String::from_utf8_lossy(&buf).into_owned()
}

/// A live generation and the object protocol of `gnoblin.model` in it.
struct Generation {
    ctx: GnoblinCtx,
    api: Api,
    closed: bool,
    _lock: MutexGuard<'static, ()>,
}

impl Generation {
    fn open() -> Generation {
        let lock = process_lock();
        host::reset_session();
        let ctx = host::open_generation("guest-operations", abi::LANG_NATIVE).expect("a generation opens");
        let mut raw: *const abi::GnoblinObjectApi = std::ptr::null();
        // SAFETY: `raw` is a live local the library writes.
        let code = unsafe { (host::api().object_api)(ctx, GnoblinStr::borrowed("gnoblin.model"), &raw mut raw) };
        assert_eq!(code, abi::E_OK, "{}", last_error());
        // SAFETY: the table `object_api` returns is static.
        let api = Api::new(unsafe { &*raw }, ctx, last_error);
        Generation {
            ctx,
            api,
            closed: false,
            _lock: lock,
        }
    }

    fn begin(&self) -> Obj {
        let mut op = 0;
        // SAFETY: `operation_begin` is a function of the core's table and `op` a live local.
        let code = unsafe { (host::api().operation_begin)(self.ctx, &raw mut op) };
        assert_eq!(code, abi::E_OK, "{}", last_error());
        assert_ne!(op, 0);
        op
    }

    fn finish(&self, op: Obj, code: &str, words: &str) -> i32 {
        // SAFETY: `operation_finish` is a function of the core's table; the strings are borrowed for the call.
        unsafe { (host::api().operation_finish)(self.ctx, op, GnoblinStr::borrowed(code), GnoblinStr::borrowed(words)) }
    }

    fn turn(&self) {
        for _ in 0..4 {
            // SAFETY: `dispatch` is a function of the core's table.
            unsafe { (host::api().dispatch)(self.ctx, 0) };
        }
    }

    fn call(&self, obj: Obj, name: &str, args: &[Val]) -> Val {
        let class = self.api.class_of(obj).expect("the object's class");
        let member = self.api.member(class, abi::MEMBER_METHOD, name).expect("the method");
        self.api
            .call(obj, member, args)
            .unwrap_or_else(|error| panic!("{name}: {error}"))
    }

    fn text(&self, obj: Obj, name: &str) -> String {
        let class = self.api.class_of(obj).expect("the object's class");
        let member = self
            .api
            .member(class, abi::MEMBER_PROPERTY, name)
            .expect("the property");
        match self.api.get(obj, member).expect("the property reads") {
            Val::Text(text) => text,
            other => format!("{other:?}"),
        }
    }

    /// The value of the operation's `status`: `pending`, `succeeded` or `failed`.
    fn status(&self, obj: Obj) -> &'static str {
        let class = self.api.class_of(obj).expect("the object's class");
        let member = self.api.member(class, abi::MEMBER_PROPERTY, "status").expect("status");
        let Val::Enum { class, value } = self.api.get(obj, member).expect("status reads") else {
            panic!("status is an enum value");
        };
        ["pending", "succeeded", "failed"]
            .into_iter()
            .find(|name| self.api.member(class, abi::MEMBER_VALUE, name).ok() == Some(value))
            .expect("a value of operation_status")
    }

    /// Logs `then` and `catch:<code>` of `op` into `log`.
    fn hear(&self, op: Obj, log: &Rc<RefCell<Vec<String>>>) {
        let done = Rc::clone(log);
        self.call(
            op,
            "then",
            &[Val::Closure(closure(move |_, _| {
                done.borrow_mut().push("then".to_owned());
                Ok(Val::None)
            }))],
        );
        let failed = Rc::clone(log);
        self.call(
            op,
            "catch",
            &[Val::Closure(closure(move |_, args| {
                let code = match args.get(1) {
                    Some(Val::Text(code)) => code.clone(),
                    other => format!("{other:?}"),
                };
                failed.borrow_mut().push(format!("catch:{code}"));
                Ok(Val::None)
            }))],
        );
    }

    fn close(&mut self) {
        if !self.closed {
            self.closed = true;
            host::close_generation(self.ctx);
        }
    }
}

impl Drop for Generation {
    fn drop(&mut self) {
        self.close();
        host::reset_session();
    }
}

#[test]
fn a_guest_operation_settles_once_and_a_second_settle_is_refused() {
    let generation = Generation::open();
    let log = Rc::new(RefCell::new(Vec::new()));
    let op = generation.begin();
    generation.hear(op, &log);
    assert_eq!(generation.status(op), "pending");

    assert_eq!(generation.finish(op, "", ""), abi::E_OK, "{}", last_error());
    assert!(
        log.borrow().is_empty(),
        "the listeners are told from the next turn, never inside the call"
    );
    generation.turn();
    assert_eq!(*log.borrow(), ["then"]);
    assert_eq!(generation.status(op), "succeeded");

    assert_eq!(generation.finish(op, "denied", "too late"), abi::E_REFUSED);
    assert!(last_error().contains("settles once"), "{}", last_error());
    generation.turn();
    assert_eq!(*log.borrow(), ["then"], "a refused settle tells nobody");
    assert_eq!(generation.status(op), "succeeded", "and changes nothing");
    assert_eq!(generation.text(op, "error_code"), "");
}

#[test]
fn a_guest_operation_fails_with_its_code_and_one_the_shell_cancelled_cannot_be_settled() {
    let generation = Generation::open();
    let log = Rc::new(RefCell::new(Vec::new()));
    let failed = generation.begin();
    generation.hear(failed, &log);
    assert_eq!(
        generation.finish(failed, "unavailable", "PipeWire is not running"),
        abi::E_OK
    );
    generation.turn();
    assert_eq!(*log.borrow(), ["catch:unavailable"]);
    assert_eq!(generation.text(failed, "error"), "PipeWire is not running");

    let cancelled = generation.begin();
    assert!(matches!(generation.call(cancelled, "cancel", &[]), Val::Bool(true)));
    assert_eq!(generation.finish(cancelled, "", ""), abi::E_REFUSED);
    assert_eq!(generation.text(cancelled, "error_code"), "cancelled");
}

#[test]
fn a_guest_cannot_settle_an_operation_of_the_core_or_an_object_that_is_not_one() {
    let generation = Generation::open();
    let op = generation.begin();
    // `map` makes an operation of the core's own: only the core settles it.
    let mapped = generation.call(op, "map", &[Val::Closure(closure(|_, _| Ok(Val::None)))]);
    let mapped = mapped.object().expect("an operation");
    assert_eq!(generation.finish(mapped, "", ""), abi::E_TYPE);
    assert!(last_error().contains("operation_begin"), "{}", last_error());
    assert_eq!(generation.status(mapped), "pending");

    let timers = generation.api.class("timers").expect("the timers class");
    let timers = generation.api.create(timers, &[]).expect("the timers service");
    assert_eq!(generation.finish(timers, "", ""), abi::E_TYPE);
    assert!(last_error().contains("not an operation"), "{}", last_error());
    assert_eq!(generation.finish(0xdead_beef, "", ""), abi::E_STALE);
}

#[test]
fn a_guest_operation_left_pending_fails_cancelled_when_the_generation_ends() {
    let mut generation = Generation::open();
    let log = Rc::new(RefCell::new(Vec::new()));
    let pending = generation.begin();
    generation.hear(pending, &log);
    let settled = generation.begin();
    assert_eq!(generation.finish(settled, "", ""), abi::E_OK);
    generation.turn();
    assert!(log.borrow().is_empty());

    generation.close();
    assert_eq!(
        *log.borrow(),
        ["catch:cancelled"],
        "the generation's end settles what its guest left pending, while the shell's code can still hear it"
    );
    let late = generation.finish(pending, "", "");
    assert!(
        late == abi::E_RETIRED || late == abi::E_STALE,
        "a settle after the generation ended is refused, never a panic: {late} {}",
        last_error()
    );
}
